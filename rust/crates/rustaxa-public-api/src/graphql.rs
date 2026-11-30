//! GraphQL request decoding and execution for the public HTTP listener.

use async_graphql::dynamic::{Schema, SchemaError};
use async_graphql::{Request, Response, ServerError, Variables};
use async_graphql_parser::types::OperationType;
use rustaxa_execution::ProductionQueryClient;
use serde_json::{json, Value};

mod compatibility;
mod introspection;
mod resolve;
mod schema;

type MaxPeerChainSize = dyn Fn() -> Option<u64> + Send + Sync;
type SubmitTransaction = dyn Fn(&[u8]) -> Result<[u8; 32], String> + Send + Sync;

/// Executes requests against the public Taraxa GraphQL schema.
pub struct Graphql {
    schema: Schema,
}

impl Graphql {
    /// Builds the schema once. The query client reads native chain state and
    /// the submission port admits signed canonical transaction bytes. The
    /// peer reader supplies the highest advertised block, if available.
    pub fn new(
        chain_id: u64,
        query: ProductionQueryClient,
        submit: impl Fn(&[u8]) -> Result<[u8; 32], String> + Send + Sync + 'static,
        max_peer_chain_size: impl Fn() -> Option<u64> + Send + Sync + 'static,
    ) -> Result<Self, SchemaError> {
        Ok(Self {
            schema: schema::build(chain_id)?
                .data(query)
                .data(Box::new(submit) as Box<SubmitTransaction>)
                .data(Box::new(max_peer_chain_size) as Box<MaxPeerChainSize>)
                .finish()?,
        })
    }

    /// Executes a raw or JSON request and returns the public JSON envelope.
    /// The HTTP listener sends this envelope with status 200, even on errors.
    pub async fn execute(&self, content_type: Option<&str>, body: &[u8]) -> Value {
        let request = match request(content_type, body) {
            Ok(request) => request,
            Err(message) => return error_response(message),
        };
        match serde_json::to_value(execute(&self.schema, request).await) {
            Ok(value) => value,
            Err(error) => error_response(&format!("Unable to process request: {error}")),
        }
    }
}

async fn execute(schema: &Schema, mut request: Request) -> Response {
    let name = request.operation_name.take();
    let parsed = match request.parsed_query() {
        Ok(document) => document,
        Err(error) => {
            return Response::from_errors(vec![compatibility::syntax_error(&request.query, error)])
        }
    };
    let operation =
        if let Some(name) = name.as_deref() {
            match parsed.operations.iter().find(|(candidate, _)| {
                candidate.is_some_and(|candidate| candidate.as_str() == name)
            }) {
                Some((_, operation)) => Some(operation),
                None => {
                    return Response::from_errors(vec![ServerError::new(
                        format!("Missing operation name: {name}"),
                        None,
                    )])
                }
            }
        } else if parsed.operations.iter().count() == 1 {
            parsed
                .operations
                .iter()
                .next()
                .map(|(_, operation)| operation)
        } else {
            None
        };
    if let Some(operation) =
        operation.filter(|operation| operation.node.ty == OperationType::Subscription)
    {
        return Response::from_errors(vec![ServerError::new(
            "Unexpected subscription",
            Some(operation.pos),
        )]);
    }
    let selections = operation.map(|operation| operation.node.selection_set.node.clone());
    request.operation_name = name;
    let mut response = schema
        .execute(request.data(compatibility::MissingBlocks::default()))
        .await;
    response
        .errors
        .iter_mut()
        .for_each(compatibility::validation_error);
    if let Some(selections) = selections {
        compatibility::add_missing_selection_errors(&selections, &mut response.errors);
    }

    response
}

fn request(content_type: Option<&str>, body: &[u8]) -> Result<Request, &'static str> {
    if content_type == Some("application/graphql") {
        let query =
            std::str::from_utf8(body).map_err(|_| "Unable to process request: invalid UTF-8")?;
        return Ok(Request::new(query));
    }

    let text = std::str::from_utf8(body).map_err(|_| "Unable to parse request json data")?;
    let document = crate::rpc::request::parse(text).ok_or("Unable to parse request json data")?;
    let missing_query = "Invalid request json data: Missing 'query' in graphql request";
    let Value::Object(mut document) = document else {
        return Err(missing_query);
    };
    const INVALID_DOCUMENT: &str =
        "Unable to process request: GraphQL:1:1: Expected https://spec.graphql.org/October2021/#Document";
    const INVALID_STRING: &str =
        "Unable to process request json data: Type is not convertible to string";
    let query = match document.remove("query").ok_or(missing_query)? {
        Value::String(query) => query,
        Value::Null | Value::Bool(_) | Value::Number(_) => return Err(INVALID_DOCUMENT),
        Value::Array(_) | Value::Object(_) => return Err(INVALID_STRING),
    };
    let mut request = Request::new(query);

    if let Some(name) = document.remove("operationName") {
        let name = match name {
            Value::String(name) => name,
            Value::Null => String::new(),
            Value::Bool(value) => value.to_string(),
            Value::Number(value) => value.to_string(),
            Value::Array(_) | Value::Object(_) => {
                return Err(
                    "Unable to process request json data: Type is not convertible to string",
                );
            }
        };
        if !name.is_empty() {
            request = request.operation_name(name);
        }
    }

    if let Some(variables) = document.remove("variables") {
        if !variables.is_object() {
            return Err("Invalid request  json data: Variables object must be of map type");
        }
        request = request.variables(Variables::from_json(variables));
    }
    Ok(request)
}

fn error_response(message: &str) -> Value {
    json!({"data": null, "errors": [{"message": message}]})
}

#[cfg(test)]
mod tests;
