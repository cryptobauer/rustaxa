//! The legacy Ethereum address, topic, and block-range criteria.

use std::collections::HashSet;

use serde_json::Value;

use crate::receipt::LogEntry;
use crate::rpc::Error;
use crate::rpc::account::parameters::{
    address, block_hash, block_number, json_string, object_field,
};

/// A log matches when its block is in range and every constrained topic slot
/// and address clause matches. An empty clause accepts any value.
pub(crate) struct LogFilter {
    pub(super) from: u64,
    pub(super) to: Option<u64>,
    addresses: HashSet<[u8; 20]>,
    topics: [HashSet<[u8; 32]>; 4],
}

impl LogFilter {
    pub(super) fn polling(
        criteria: &Value,
        latest: impl FnOnce() -> Result<u64, Error>,
    ) -> Result<Self, Error> {
        let from = match block_bound(criteria, "fromBlock")? {
            Some(from) => from,
            None => latest()?,
        };
        let to = block_bound(criteria, "toBlock")?;
        let mut filter = Self::subscription(criteria)?;
        filter.from = from;
        filter.to = to;
        Ok(filter)
    }

    /// Parses WebSocket log criteria. The subscription uses only addresses and
    /// topics and receives new observations at any finalized height.
    pub(crate) fn subscription(criteria: &Value) -> Result<Self, Error> {
        Ok(Self {
            from: 0,
            to: None,
            addresses: parse_addresses(criteria)?,
            topics: parse_topics(criteria)?,
        })
    }

    pub(super) fn contains_period(&self, period: u64) -> bool {
        self.from <= period && self.to.is_none_or(|to| period <= to)
    }

    pub(super) fn matches(&self, log: &LogEntry) -> bool {
        (self.addresses.is_empty() || self.addresses.contains(&log.address))
            && self.topics.iter().enumerate().all(|(index, options)| {
                options.is_empty()
                    || log
                        .topics
                        .get(index)
                        .is_some_and(|topic| options.contains(topic))
            })
    }

    pub(super) fn bloom_clauses(&self) -> impl Iterator<Item = impl Iterator<Item = &[u8]>> {
        std::iter::once(Clause::Addresses(&self.addresses))
            .chain(self.topics.iter().map(Clause::Topics))
            .filter(|clause| !clause.is_empty())
            .map(Clause::values)
    }
}

enum Clause<'a> {
    Addresses(&'a HashSet<[u8; 20]>),
    Topics(&'a HashSet<[u8; 32]>),
}

impl<'a> Clause<'a> {
    fn is_empty(&self) -> bool {
        match self {
            Self::Addresses(addresses) => addresses.is_empty(),
            Self::Topics(topics) => topics.is_empty(),
        }
    }

    fn values(self) -> impl Iterator<Item = &'a [u8]> {
        let (addresses, topics) = match self {
            Self::Addresses(addresses) => (Some(addresses), None),
            Self::Topics(topics) => (None, Some(topics)),
        };
        addresses
            .into_iter()
            .flatten()
            .map(|address| address.as_slice())
            .chain(topics.into_iter().flatten().map(|topic| topic.as_slice()))
    }
}

fn block_bound(criteria: &Value, field: &str) -> Result<Option<u64>, Error> {
    match object_field(criteria, field) {
        Some(value) => block_number(&json_string(value)?),
        None => Ok(None),
    }
}

fn parse_addresses(criteria: &Value) -> Result<HashSet<[u8; 20]>, Error> {
    match object_field(criteria, "address") {
        Some(Value::Array(addresses)) => addresses
            .iter()
            .map(|value| address(&json_string(value)?))
            .collect(),
        Some(value) => Ok(HashSet::from([address(&json_string(value)?)?])),
        None => Ok(HashSet::new()),
    }
}

fn parse_topics(criteria: &Value) -> Result<[HashSet<[u8; 32]>; 4], Error> {
    let mut topics: [HashSet<[u8; 32]>; 4] = Default::default();
    let values = match criteria.get("topics") {
        Some(Value::Array(values)) if values.len() <= topics.len() => values,
        Some(Value::Array(_)) => {
            return Err(invalid_topics(
                "only up to four topic slots may be specified",
            ));
        }
        Some(Value::Object(values)) if values.len() > topics.len() => {
            return Err(invalid_topics(
                "only up to four topic slots may be specified",
            ));
        }
        Some(Value::Object(values)) if !values.is_empty() => {
            return Err(invalid_topics(
                "in Json::Value::operator[](ArrayIndex)const: requires arrayValue",
            ));
        }
        _ => return Ok(topics),
    };
    for (slot, value) in topics.iter_mut().zip(values) {
        let options = match value {
            Value::Array(options) => options.as_slice(),
            option => std::slice::from_ref(option),
        };
        for option in options.iter().filter(|option| !option.is_null()) {
            slot.insert(block_hash(&json_string(option)?)?);
        }
    }
    Ok(topics)
}

fn invalid_topics(reason: &str) -> Error {
    Error::Procedure {
        code: -32602,
        message: format!(
            "INVALID_PARAMS: Invalid method parameters (invalid name and/or type) recognised: {reason}"
        ),
        data: Value::Null,
    }
}
