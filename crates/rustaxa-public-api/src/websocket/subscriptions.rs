//! Per-connection JSON-RPC subscription registration and response encoding.

use std::{borrow::Cow, collections::BTreeMap};

use serde_json::{Value, json};

use crate::rpc::filters::LogFilter;
use crate::rpc::{Error, legacy_number};

const ARRAY_INDEX_ERROR: &str = "in Json::Value::operator[](ArrayIndex)const: requires arrayValue";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Topic {
    Heads,
    PendingTransactions,
    DagBlocks,
    FinalizedDagBlocks,
    PbftBlocks,
    PillarBlocks,
    Logs,
}

pub(super) enum Options {
    Basic,
    Full,
    Logs(Box<LogFilter>),
}

pub(super) struct Subscription {
    pub topic: Topic,
    pub options: Options,
}

#[derive(Default)]
pub(super) struct Subscriptions {
    next_id: u32,
    pub active: BTreeMap<u32, Subscription>,
}

impl Subscriptions {
    /// Return None for requests outside the subscription methods so RPC can dispatch them.
    pub fn handle(&mut self, request: &Value) -> Option<Value> {
        let params = &request["params"];
        let result = match request["method"].as_str()? {
            "eth_subscribe" => self.subscribe(params).map(Some),
            "eth_unsubscribe" => self.unsubscribe(params),
            _ => return None,
        };
        let default_id = json!(0);
        let id = request.get("id").unwrap_or(&default_id);
        let mut response = json!({"id": id, "jsonrpc": "2.0"});
        match result {
            Ok(Some(result)) => response["result"] = result,
            Ok(None) => {}
            Err(message) => response["error"] = json!({"code": -32603, "message": message}),
        }
        Some(response)
    }

    fn subscribe(&mut self, params: &Value) -> Result<Value, String> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or("Subscription ID limit exceeded")?;
        let id = self.next_id;
        let params = positional(params)?;
        if let Some(topic) = params.first() {
            let options = if let [_, options] = params {
                options
            } else {
                &Value::Null
            };
            self.active.insert(id, parse(topic, options)?);
        }
        Ok(json!(quantity(id)))
    }

    fn unsubscribe(&mut self, params: &Value) -> Result<Option<Value>, String> {
        let Some(value) = positional(params)?.first() else {
            return Ok(None);
        };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "The legacy endpoint uses the low 32 bits of the parsed subscription ID."
        )]
        let id = get_uint(value)? as u32;
        let removed = self.active.remove(&id).is_some();
        Ok(Some(json!(quantity(u32::from(removed)))))
    }
}

fn positional(value: &Value) -> Result<&[Value], String> {
    match value {
        Value::Array(values) => Ok(values),
        Value::Object(values) if !values.is_empty() => Err(ARRAY_INDEX_ERROR.into()),
        _ => Ok(&[]),
    }
}

fn parse(topic: &Value, options: &Value) -> Result<Subscription, String> {
    let name = match topic {
        Value::String(name) => Cow::Borrowed(name.as_str()),
        Value::Null => Cow::Borrowed(""),
        Value::Number(_) | Value::Bool(_) => Cow::Owned(topic.to_string()),
        _ => return Err("Type is not convertible to string".into()),
    };
    let (topic, options) = match name.as_ref() {
        "newHeads" => (Topic::Heads, Options::Basic),
        "newPendingTransactions" => (Topic::PendingTransactions, Options::Basic),
        "newDagBlocks" => (Topic::DagBlocks, detail(options)?),
        "newDagBlocksFinalized" => (Topic::FinalizedDagBlocks, Options::Basic),
        "newPbftBlocks" => (Topic::PbftBlocks, detail(options)?),
        "newPillarBlockData" => (Topic::PillarBlocks, detail(options)?),
        "logs" => (Topic::Logs, Options::Logs(Box::new(parse_logs(options)?))),
        _ => return Err(format!("Unknown subscription type: {name}")),
    };
    Ok(Subscription { topic, options })
}

fn parse_logs(options: &Value) -> Result<LogFilter, String> {
    if !options.is_object() && !options.is_null() {
        return Err("in Json::Value::find(begin, end): requires objectValue or nullValue".into());
    }
    LogFilter::subscription(options).map_err(error_message)
}

fn detail(value: &Value) -> Result<Options, String> {
    let full = match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        _ => return Err("Value is not convertible to bool.".into()),
    };
    Ok(if full { Options::Full } else { Options::Basic })
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "The legacy JSON reader truncates nonnegative reals after checking the u64 range."
)]
fn get_uint(value: &Value) -> Result<u64, String> {
    match value {
        Value::String(value) => legacy_number(value).map_err(error_message),
        Value::Null => Ok(0),
        Value::Bool(value) => Ok(u64::from(*value)),
        Value::Number(value) => {
            if let Some(value) = value.as_u64() {
                Ok(value)
            } else if value.is_i64() {
                Err("LargestInt out of UInt64 range".into())
            } else if let Some(value) = value
                .as_f64()
                .filter(|value| (0.0..u64::MAX as f64).contains(value))
            {
                Ok(value as u64)
            } else {
                Err("double out of UInt64 range".into())
            }
        }
        _ => Err("Value is not convertible to UInt64.".into()),
    }
}

fn error_message(error: Error) -> String {
    match error {
        Error::Procedure { code, message, .. } => format!("Exception {code} : {message}"),
        Error::Internal(message) => message,
    }
}

fn quantity(value: u32) -> String {
    format!("0x{value:x}")
}

pub(super) fn notification(id: u32, result: &Value) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":"eth_subscription","params":{{"result":{result},"subscription":"0x{id:x}"}}}}"#
    )
}
