//! Resolves accounts at a selected finalized block or at the current head.

use async_graphql::dynamic::ResolverContext;
use async_graphql::{Error, Result};
use ethereum_types::U256;
use rustaxa_execution::ProductionQueryClient;
use rustaxa_types::concrete_state::ConcreteAccount;
use std::sync::OnceLock;

use super::{FieldResult, owned, prefixed, query, read, scalar, unavailable};

struct Account {
    address: [u8; 20],
    block: Option<u64>,
    record: OnceLock<std::result::Result<Option<ConcreteAccount>, String>>,
}

pub(super) fn object(address: [u8; 20], block: Option<u64>) -> FieldResult {
    owned(Account {
        address,
        block,
        record: OnceLock::new(),
    })
}

impl Account {
    fn record(&self, query: &ProductionQueryClient) -> Result<Option<&ConcreteAccount>> {
        self.record
            .get_or_init(|| {
                query
                    .finalized_account(self.block, self.address)
                    .map_err(|error| error.to_string())
            })
            .as_ref()
            .map(Option::as_ref)
            .map_err(|message| Error::new(message.clone()))
    }
}

pub(super) fn field(context: &ResolverContext<'_>, name: &str) -> FieldResult {
    let account = context.parent_value.try_downcast_ref::<Account>()?;
    let query = query(context)?;
    match name {
        "address" => scalar(hex::encode(account.address)),
        "balance" => {
            let record = account.record(query)?;
            scalar(record.map_or_else(
                || "0x0".to_owned(),
                |record| format!("{:#x}", record.balance.value()),
            ))
        }
        "transactionCount" => {
            let record = account.record(query)?;
            let nonce = match record {
                Some(record) => record
                    .nonce
                    .as_u64()
                    .ok_or_else(|| Error::new("Account nonce exceeds the Long range"))?,
                None => 0,
            };
            scalar(nonce)
        }
        "code" => scalar(prefixed(&read(
            query.finalized_code(account.block, account.address),
        )?)),
        "storage" => {
            let slot = context.args.try_get("slot")?;
            let text = slot.string()?;
            let slot = if let Some(hex) = text.strip_prefix("0x") {
                read(U256::from_str_radix(hex, 16))?
            } else {
                read(U256::from_dec_str(text))?
            };
            let word = read(query.finalized_storage(
                account.block,
                account.address,
                slot.to_big_endian(),
            ))?;
            scalar(prefixed(&word))
        }
        _ => unavailable("Account", name),
    }
}
