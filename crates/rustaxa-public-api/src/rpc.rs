//! JSON-RPC request validation, method dispatch, and response encoding for the public listeners.

mod account;
pub(crate) mod block;
mod calls;
pub mod chain;
pub mod diagnostics;
pub(crate) mod filters;
mod methods;
pub(crate) mod request;

pub(crate) use account::parameters::number as legacy_number;

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::http::ProtocolResult;
use crate::metrics::delivery::{Outcome, RpcItems};
use crate::rpc_http::signals::{self, Dispatch, Reply, RequestContext};
use rustaxa_types::validator_signals::rpc::SubmitOutcome;

pub use filters::FilterState;
use request::{INVALID_REQUEST, PARSE_ERROR, ReplyError, reply, valid_id};

type Handler =
    dyn Fn(&[Value], &mut dyn FnMut(SubmitOutcome)) -> Result<Value, Error> + Send + Sync;

struct Method {
    parameters: &'static [ParameterType],
    optional_parameters: bool,
    handler: Box<Handler>,
}

/// A registered method's positional argument type.
#[derive(Clone, Copy)]
pub enum ParameterType {
    Any,
    String,
    Boolean,
    Object,
    Array,
}

impl ParameterType {
    fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Any => true,
            Self::String => value.is_string(),
            Self::Boolean => value.is_boolean(),
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
        }
    }
}

/// An error from a registered method.
#[derive(Debug)]
pub enum Error {
    /// The method raised an RPC exception. Its data field is always present.
    Procedure {
        code: i32,
        message: String,
        data: Value,
    },
    /// The underlying owner failed. The error applies to the entire request.
    Internal(String),
}

/// An owned registry of public JSON-RPC methods. The listeners share it after registration.
#[derive(Default)]
pub struct Dispatcher {
    methods: HashMap<&'static str, Method>,
}

impl Dispatcher {
    /// Creates a dispatcher with no registered methods.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces a method. Arguments with a nonempty signature must match its
    /// length and types. An empty signature accepts and ignores any valid params field.
    pub fn register_method(
        &mut self,
        name: &'static str,
        params: &'static [ParameterType],
        handler: impl Fn(&[Value]) -> Result<Value, Error> + Send + Sync + 'static,
    ) {
        self.methods.insert(
            name,
            Method {
                parameters: params,
                optional_parameters: false,
                handler: Box::new(move |args, _| handler(args)),
            },
        );
    }

    // Legacy optional positional signatures validate the prefix supplied by the caller.
    // They still require an array, even if the array is empty.
    fn register_method_with_optional_parameters(
        &mut self,
        name: &'static str,
        params: &'static [ParameterType],
        handler: impl Fn(&[Value]) -> Result<Value, Error> + Send + Sync + 'static,
    ) {
        self.methods.insert(
            name,
            Method {
                parameters: params,
                optional_parameters: true,
                handler: Box::new(move |args, _| handler(args)),
            },
        );
    }

    /// Dispatches one request or batch and returns its compact JSON response. A nonempty
    /// batch returns replies in request order. An owner failure returns one internal error.
    pub fn dispatch(&self, request: &str) -> String {
        let Some(request) = request::parse(request) else {
            return PARSE_ERROR.encode(&Value::Null).to_string();
        };
        self.dispatch_request(&request)
    }

    pub(crate) fn dispatch_http(
        &self,
        input: &str,
        context: Option<RequestContext>,
        observe_protocol: bool,
    ) -> (String, Option<ProtocolResult>, Option<Reply>) {
        let request = request::parse(input);
        let mut dispatch = signals::enabled().then(|| Dispatch::new(request.as_ref(), context));
        let mut reply = || match &request {
            Some(request) => self.dispatch_reply_inner(request, dispatch.as_mut()),
            None => PARSE_ERROR.encode(&Value::Null),
        };
        let reply = if let Some(trace) = context.and_then(|context| context.trace) {
            trace.dispatch(reply)
        } else {
            reply()
        };
        let observation = observe_protocol.then(|| {
            let mut observation = observe_reply(&reply);
            observation.rpc_method = request.as_ref().map(|request| {
                if request.is_array() {
                    "batch"
                } else {
                    request["method"]
                        .as_str()
                        .and_then(|name| self.methods.get_key_value(name))
                        .map_or("unknown", |(name, _)| *name)
                }
            });
            observation
        });
        let reply = reply.to_string();
        (reply, observation, dispatch.as_ref().map(Dispatch::reply))
    }

    /// Dispatches a WebSocket message. The legacy listener sends an empty text
    /// frame when the JSON parser rejects the message.
    #[cfg(test)]
    pub(crate) fn dispatch_websocket(&self, request: &str) -> String {
        request::parse(request)
            .map(|request| self.dispatch_request(&request))
            .unwrap_or_default()
    }

    pub(crate) fn dispatch_request(&self, request: &Value) -> String {
        self.dispatch_reply(request).to_string()
    }

    pub(crate) fn dispatch_reply(&self, request: &Value) -> Value {
        self.dispatch_reply_inner(request, None)
    }

    fn dispatch_reply_inner(&self, request: &Value, mut dispatch: Option<&mut Dispatch>) -> Value {
        let response = match request {
            Value::Array(batch) if !batch.is_empty() => batch
                .iter()
                .enumerate()
                .map(|(item, entry)| {
                    if let Some(dispatch) = dispatch.as_deref_mut() {
                        dispatch.next_item(item);
                    }
                    self.dispatch_one(entry, dispatch.as_deref_mut())
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array),
            Value::Array(_) => Ok(INVALID_REQUEST.encode(&Value::Null)),
            _ => self.dispatch_one(request, dispatch),
        };
        response.unwrap_or_else(|message| {
            ReplyError::new(-32603, &message).encode(valid_id(request).unwrap_or(&Value::Null))
        })
    }

    fn dispatch_one(
        &self,
        request: &Value,
        mut dispatch: Option<&mut Dispatch>,
    ) -> Result<Value, String> {
        let mut has_decision = false;
        let result = self.invoke(request, dispatch.as_deref_mut(), &mut has_decision);
        if let Some(dispatch) = dispatch
            && !has_decision
            && request.get("method").and_then(Value::as_str) == Some(signals::SUBMIT)
        {
            dispatch.decision(SubmitOutcome::FailedBeforeDecision);
        }
        result
    }

    fn invoke(
        &self,
        request: &Value,
        mut dispatch: Option<&mut Dispatch>,
        has_decision: &mut bool,
    ) -> Result<Value, String> {
        let id = valid_id(request);
        let params = &request["params"];
        let Some(method_name) = request["method"].as_str().filter(|_| {
            request["jsonrpc"] == "2.0"
                && (request.get("id").is_none() || id.is_some())
                && (params.is_null() || params.is_array() || params.is_object())
        }) else {
            return Ok(INVALID_REQUEST.encode(id.unwrap_or(&Value::Null)));
        };
        let request_id = id.unwrap_or(&Value::Null);

        let Some(method) = self.methods.get(method_name) else {
            return Ok(ReplyError::new(
                -32601,
                "METHOD_NOT_FOUND: The method being requested is not available on this server",
            )
            .encode(request_id));
        };
        if id.is_none() {
            return Ok(ReplyError::new(
                -32604,
                "PROCEDURE_IS_METHOD: The requested notification is declared as a method",
            )
            .encode(request_id));
        }

        let args = if method.parameters.is_empty() && !method.optional_parameters {
            &[][..]
        } else if let Some(args) = params.as_array().filter(|args| {
            (args.len() == method.parameters.len()
                || (method.optional_parameters && args.len() < method.parameters.len()))
                && method
                    .parameters
                    .iter()
                    .zip(args.iter())
                    .all(|(parameter, arg)| parameter.accepts(arg))
        }) {
            args.as_slice()
        } else {
            return Ok(ReplyError::new(
                -32602,
                "INVALID_PARAMS: Invalid method parameters (invalid name and/or type) recognised",
            )
            .encode(request_id));
        };

        let started = dispatch.as_deref_mut().map(Dispatch::method_started);
        let result = (method.handler)(args, &mut |outcome| {
            *has_decision = true;
            if let Some(dispatch) = dispatch.as_deref_mut() {
                dispatch.decision(outcome);
            }
        });
        if let Some((dispatch, started)) = dispatch.zip(started) {
            dispatch.method_finished(started);
        }
        match result {
            Ok(result) => Ok(reply(request_id, "result", result)),
            Err(Error::Procedure {
                code,
                message,
                data,
            }) => Ok(reply(
                request_id,
                "error",
                Value::Object(Map::from_iter([
                    ("code".to_owned(), Value::from(code)),
                    ("message".to_owned(), Value::String(message)),
                    ("data".to_owned(), data),
                ])),
            )),
            Err(Error::Internal(message)) => Err(message),
        }
    }
}

pub(crate) fn observe_reply(reply: &Value) -> ProtocolResult {
    let replies = reply
        .as_array()
        .map_or_else(|| std::slice::from_ref(reply), Vec::as_slice);
    let errors = replies
        .iter()
        .filter(|reply| reply.get("error").is_some())
        .count();
    let rpc_items = RpcItems {
        success: (replies.len() - errors) as u64,
        error: errors as u64,
    };
    ProtocolResult {
        rpc_method: None,
        outcome: (errors != 0).then_some(Outcome::RpcError),
        rpc_items,
    }
}

#[cfg(test)]
mod tests;
