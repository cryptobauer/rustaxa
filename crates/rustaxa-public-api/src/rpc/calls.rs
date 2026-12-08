//! Ethereum simulation, gas price, and signed transaction submission.

pub(super) mod parameters;
mod submission;

use ethereum_types::U256;
use rustaxa_execution::{ProductionApplication, ProductionQueryClient};
use rustaxa_types::{FinalChainCallOutcome, FinalChainCallRequest};
use serde_json::Value;

use super::account::parameters::{block_argument, block_number, json_string};
use super::{Dispatcher, Error, Method, ParameterType};
use parameters::transaction_request;

impl Dispatcher {
    /// Registers call simulation, gas estimation, and the current gas price bid.
    /// Simulations run on finalized state. Calls include revert data when present.
    /// Estimates return the compatible upper bound within five percent of the lower bound.
    pub fn register_eth_execution(&mut self, query: ProductionQueryClient, default_gas_limit: u64) {
        let call_query = query.clone();
        self.register_method(
            "eth_call",
            &[ParameterType::Object, ParameterType::Any],
            move |args| {
                let period = block_argument(&args[1], |hash| {
                    let lookup = call_query
                        .final_chain_block_number_by_hash(hash)
                        .map_err(owner_error)?;
                    Ok(lookup.found.then_some(lookup.value))
                })?;
                let period = resolve_period(&call_query, period)?;
                let mut request = transaction_request(&args[0], default_gas_limit)?;
                request.block_number = period.into();
                let outcome = call_query
                    .final_chain_native_call(request)
                    .map_err(owner_error)?;
                call_response(outcome).map(Value::String)
            },
        );

        let estimate_query = query.clone();
        self.register_method_with_optional_parameters(
            "eth_estimateGas",
            &[ParameterType::Object, ParameterType::Any],
            move |args| {
                let tag = json_string(args.get(1).unwrap_or(&Value::Null))?;
                let mut request =
                    transaction_request(args.first().unwrap_or(&Value::Null), default_gas_limit)?;
                let period = if tag.is_empty() {
                    None
                } else {
                    block_number(&tag)?
                };
                request.block_number = resolve_period(&estimate_query, period)?.into();
                let estimate = estimate_gas(request, |request| {
                    estimate_query
                        .final_chain_native_call(request)
                        .map_err(owner_error)
                })?;
                Ok(Value::String(format!("0x{estimate:x}")))
            },
        );

        self.register_method("eth_gasPrice", &[], move |_| {
            let pool = query.transaction_pool_status().map_err(owner_error)?;
            let bid = U256::from_big_endian(&pool.gas_price_bid);
            Ok(Value::String(format!("0x{bid:x}")))
        });
    }

    /// Registers signed legacy transaction admission on the live production owner.
    /// Calls the supplied observer once for each transaction newly admitted by this method.
    /// Rejected submissions return the owner's reason and never notify the observer.
    pub fn register_eth_submission(
        &mut self,
        application: ProductionApplication,
        observe: impl Fn([u8; 32]) + Send + Sync + 'static,
    ) {
        self.methods.insert(
            crate::rpc_http::signals::SUBMIT,
            Method {
                parameters: &[ParameterType::String],
                optional_parameters: false,
                handler: Box::new(move |args, decision| {
                    let hash = submission::submit_raw_transaction(
                        &application,
                        args[0].as_str().unwrap(),
                        &observe,
                        decision,
                    )?;
                    Ok(Value::String(hash))
                }),
            },
        );
    }
}

fn resolve_period(query: &ProductionQueryClient, period: Option<u64>) -> Result<u64, Error> {
    match period {
        Some(period) => Ok(period),
        None => query.final_chain_last_block_number().map_err(owner_error),
    }
}

fn owner_error(error: anyhow::Error) -> Error {
    Error::Internal(error.to_string())
}

fn execution_error(outcome: &FinalChainCallOutcome) -> Option<&str> {
    if !outcome.consensus_err.is_empty() {
        Some(&outcome.consensus_err)
    } else if !outcome.code_err.is_empty() {
        Some(&outcome.code_err)
    } else {
        None
    }
}

fn call_response(outcome: FinalChainCallOutcome) -> Result<String, Error> {
    match execution_error(&outcome) {
        None => Ok(hex_data(&outcome.code_retval)),
        Some(message) => Err(Error::Procedure {
            code: if outcome.code_retval.is_empty() { 0 } else { 3 },
            message: message.to_owned(),
            data: if outcome.code_retval.is_empty() {
                Value::Null
            } else {
                Value::String(hex_data(&outcome.code_retval))
            },
        }),
    }
}

fn estimate_gas(
    mut request: FinalChainCallRequest,
    mut run: impl FnMut(FinalChainCallRequest) -> Result<FinalChainCallOutcome, Error>,
) -> Result<u64, Error> {
    let outcome = run(request.clone())?;
    if let Some(message) = execution_error(&outcome) {
        return Err(Error::Internal(message.to_owned()));
    }
    let mut low = outcome.gas_used.as_u64();
    let mut high = request.gas_limit.as_u64();
    if low > high {
        return Err(Error::Internal("out of gas".into()));
    }

    while high - low > high / 20 {
        let middle = low + (high - low) / 2;
        request.gas_limit = middle.into();
        let outcome = run(request.clone())?;
        if !outcome.consensus_err.is_empty() {
            return Err(Error::Internal(outcome.consensus_err));
        }
        if outcome.code_err.is_empty() {
            high = middle;
        } else if middle == low {
            break;
        } else {
            low = middle;
        }
    }
    Ok(high)
}

fn hex_data(bytes: &[u8]) -> String {
    format!("0x{}", hex::encode(bytes))
}

#[cfg(test)]
mod tests;
