//! Preserves the legacy wire forms for GraphQL errors and missing block slots.

use async_graphql::dynamic::{FieldValue, ResolverContext};
use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo,
};
use async_graphql::{
    Error, Pos, QueryPathNode, QueryPathSegment, ServerError, ServerResult, Value,
};
use async_graphql_parser::types::{Selection, SelectionSet};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(super) struct MissingBlocks(Mutex<HashMap<String, Vec<usize>>>);

pub(super) fn missing_block(context: &ResolverContext<'_>, index: usize) -> FieldValue<'static> {
    // The legacy Blocks resolver includes null for a missing header within its range.
    if let (Some(path), Some(missing)) = (context.path_node, context.data_opt::<MissingBlocks>()) {
        missing
            .0
            .lock()
            .unwrap()
            .entry(path.to_string())
            .or_default()
            .push(index);
    }
    FieldValue::NULL
}

impl MissingBlocks {
    fn contains(&self, path: &QueryPathNode<'_>) -> bool {
        let (Some(parent), QueryPathSegment::Index(index)) = (path.parent, path.segment) else {
            return false;
        };
        self.0
            .lock()
            .unwrap()
            .get(&parent.to_string())
            .is_some_and(|missing| missing.contains(&index))
    }
}

pub(super) struct ResolverCompatibility;

impl ExtensionFactory for ResolverCompatibility {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

#[async_graphql::async_trait::async_trait]
impl Extension for ResolverCompatibility {
    async fn resolve(
        &self,
        context: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        if info.name == "blocks"
            && context
                .data_opt::<MissingBlocks>()
                .is_some_and(|missing| missing.contains(info.path_node))
        {
            return Ok(Some(Value::Null));
        }
        next.run(context, info).await
    }
}

pub(super) fn field_error(context: &ResolverContext<'_>, error: Error) {
    let name = context.item.node.response_key().node.as_str();
    let error = ServerError::new(
        format!("Field error name: {name} unknown error: {}", error.message),
        Some(context.item.pos),
    );
    context.add_error(context.set_error_path(error));
}

pub(super) fn validation_error(error: &mut ServerError) {
    if let Some((field, object)) = error
        .message
        .strip_prefix("Unknown field \"")
        .and_then(|message| message.split_once("\" on type \""))
        .and_then(|(field, object)| object.split_once("\".").map(|(object, _)| (field, object)))
    {
        error.message = format!("Undefined field type: {object} name: {field}");
    } else if let Some(name) = error
        .message
        .strip_prefix("Unknown operation named \"")
        .and_then(|message| message.strip_suffix('"'))
    {
        error.message = format!("Missing operation name: {name}");
    }
}

pub(super) fn add_missing_selection_errors(set: &SelectionSet, errors: &mut Vec<ServerError>) {
    for selection in &set.items {
        let Selection::Field(field) = &selection.node else {
            continue;
        };
        let children = &field.node.selection_set.node;
        if children.items.is_empty() {
            continue;
        }
        let mut object_type = None;
        let all_undefined = children.items.iter().all(|child| {
            let Selection::Field(child) = &child.node else {
                return false;
            };
            let object = errors.iter().find_map(|error| {
                if error.locations.as_slice() != [child.pos] {
                    return None;
                }
                error
                    .message
                    .strip_prefix("Undefined field type: ")?
                    .split_once(" name: ")
                    .map(|(object, _)| object)
            });
            object_type = object;
            object.is_some()
        });
        if all_undefined {
            if let Some(object) = object_type {
                errors.push(ServerError::new(
                    format!("Missing fields on non-scalar type: {object}"),
                    Some(field.pos),
                ));
            }
        } else {
            add_missing_selection_errors(children, errors);
        }
    }
}

pub(super) fn syntax_error(query: &str, error: ServerError) -> ServerError {
    if query.trim_end().ends_with('{') {
        let position = error
            .locations
            .first()
            .copied()
            .unwrap_or(Pos { line: 1, column: 1 });
        return ServerError::new(
            format!(
                "Unable to process request: GraphQL:{}:{}: Expected https://spec.graphql.org/October2021/#SelectionSet",
                position.line, position.column
            ),
            None,
        );
    }
    ServerError::new(
        format!("Unable to process request: {}", error.message),
        None,
    )
}
