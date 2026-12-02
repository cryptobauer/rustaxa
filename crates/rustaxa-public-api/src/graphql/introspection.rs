//! Applies the metadata conventions of the legacy GraphQL service.

use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextParseQuery, NextResolve, ResolveInfo,
};
use async_graphql::registry::{MetaType, MetaTypeName, Registry};
use async_graphql::{ServerError, ServerResult, Value, Variables};
use async_graphql_parser::types::{
    ExecutableDocument, OperationType, Selection, SelectionSet, ServiceDocument, TypeKind,
    TypeSystemDefinition,
};
use std::sync::Arc;

const BUILTIN_TYPES: &[&str] = &[
    "Boolean",
    "Float",
    "ID",
    "Int",
    "String",
    "__TypeKind",
    "__DirectiveLocation",
    "__Schema",
    "__Type",
    "__Field",
    "__InputValue",
    "__EnumValue",
    "__Directive",
];
const DIRECTIVES: &[&str] = &["skip", "include", "deprecated", "specifiedBy"];

#[derive(Clone)]
pub(super) struct IntrospectionCompatibility {
    type_order: Arc<[String]>,
}

impl IntrospectionCompatibility {
    pub(super) fn new(document: &ServiceDocument) -> Self {
        let mut scalars = Vec::new();
        let mut inputs = Vec::new();
        let mut objects = Vec::new();
        for definition in &document.definitions {
            let TypeSystemDefinition::Type(definition) = definition else {
                continue;
            };
            let group = match definition.node.kind {
                TypeKind::Scalar => &mut scalars,
                TypeKind::InputObject(_) => &mut inputs,
                TypeKind::Object(_) => &mut objects,
                _ => continue,
            };
            group.push(definition.node.name.node.to_string());
        }
        Self {
            type_order: BUILTIN_TYPES
                .iter()
                .map(|name| (*name).to_owned())
                .chain(scalars)
                .chain(inputs)
                .chain(objects)
                .collect(),
        }
    }
}

impl ExtensionFactory for IntrospectionCompatibility {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

#[async_graphql::async_trait::async_trait]
impl Extension for IntrospectionCompatibility {
    async fn parse_query(
        &self,
        context: &ExtensionContext<'_>,
        query: &str,
        variables: &Variables,
        next: NextParseQuery<'_>,
    ) -> ServerResult<ExecutableDocument> {
        let document = next.run(context, query, variables).await?;
        if query.contains("includeDeprecated") {
            reject_new_deprecation_arguments(&context.schema_env.registry, &document)?;
        }
        Ok(document)
    }

    async fn resolve(
        &self,
        context: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        if !info.is_for_introspection {
            return next.run(context, info).await;
        }
        let field = (info.parent_type, info.name);
        let registry = &context.schema_env.registry;
        let value = next.run(context, info).await?;
        if field.1 == "description" {
            let description = match value {
                Some(Value::String(description))
                    if field.0 == "__Type"
                        && BUILTIN_TYPES.iter().any(|name| {
                            matches!(
                                registry.types.get(*name),
                                Some(MetaType::Scalar { description: Some(builtin), .. })
                                    if builtin == &description
                            )
                        }) =>
                {
                    Value::from("Built-in type")
                }
                _ => Value::Null,
            };
            return Ok(Some(description));
        }
        let Some(Value::List(items)) = value else {
            return Ok(value);
        };
        let items = match field {
            ("__Schema", "types") => ordered(
                items,
                registry.types.keys().map(String::as_str),
                self.type_order.iter().map(String::as_str),
            ),
            ("__Schema", "directives") => ordered(
                items,
                registry.directives.keys().map(String::as_str),
                DIRECTIVES.iter().copied(),
            ),
            ("__Directive", "locations") => items
                .into_iter()
                .filter(|value| {
                    !matches!(value, Value::Enum(name)
                        if matches!(name.as_str(), "ARGUMENT_DEFINITION" | "INPUT_FIELD_DEFINITION"))
                })
                .collect(),
            _ => items,
        };
        Ok(Some(Value::List(items)))
    }
}

fn ordered<'a>(
    items: Vec<Value>,
    current: impl ExactSizeIterator<Item = &'a str>,
    desired: impl Iterator<Item = &'a str>,
) -> Vec<Value> {
    if items.len() != current.len() {
        return items;
    }
    // The engine sorts introspection types and directives by name before
    // projection. Retain the legacy order even if no name was selected.
    let mut by_name: std::collections::BTreeMap<_, _> = current.zip(items).collect();
    desired.filter_map(|name| by_name.remove(name)).collect()
}

fn reject_new_deprecation_arguments(
    registry: &Registry,
    document: &ExecutableDocument,
) -> ServerResult<()> {
    for (_, operation) in document.operations.iter() {
        let root = match operation.node.ty {
            OperationType::Query => Some(registry.query_type.as_str()),
            OperationType::Mutation => registry.mutation_type.as_deref(),
            OperationType::Subscription => registry.subscription_type.as_deref(),
        };
        if let Some(root) = root {
            check_deprecation_arguments(registry, root, &operation.node.selection_set.node)?;
        }
    }
    for fragment in document.fragments.values() {
        check_deprecation_arguments(
            registry,
            fragment.node.type_condition.node.on.node.as_str(),
            &fragment.node.selection_set.node,
        )?;
    }
    Ok(())
}

fn check_deprecation_arguments(
    registry: &Registry,
    parent: &str,
    selection: &SelectionSet,
) -> ServerResult<()> {
    for entry in &selection.items {
        match &entry.node {
            Selection::Field(field) => {
                let name = field.node.name.node.as_str();
                if matches!(
                    (parent, name),
                    ("__Field" | "__Directive", "args") | ("__Type", "inputFields")
                ) {
                    if let Some((argument, _)) = field
                        .node
                        .arguments
                        .iter()
                        .find(|(name, _)| name.node == "includeDeprecated")
                    {
                        return Err(ServerError::new(
                            format!(
                                "Undefined argument type: {parent} field: {name} name: includeDeprecated"
                            ),
                            Some(argument.pos),
                        ));
                    }
                }
                if let Some(meta) = registry
                    .types
                    .get(parent)
                    .and_then(|ty| ty.field_by_name(name))
                {
                    check_deprecation_arguments(
                        registry,
                        MetaTypeName::concrete_typename(&meta.ty),
                        &field.node.selection_set.node,
                    )?;
                }
            }
            Selection::InlineFragment(fragment) => {
                let parent = fragment
                    .node
                    .type_condition
                    .as_ref()
                    .map_or(parent, |condition| condition.node.on.node.as_str());
                check_deprecation_arguments(registry, parent, &fragment.node.selection_set.node)?;
            }
            Selection::FragmentSpread(_) => {}
        }
    }
    Ok(())
}
