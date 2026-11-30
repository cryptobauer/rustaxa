//! Builds the runtime schema from the same SDL as the C++ service.

use async_graphql::dynamic::{
    Field, FieldFuture, InputObject, InputValue, Object, Scalar, Schema, SchemaBuilder,
    SchemaError, Subscription, SubscriptionField, SubscriptionFieldFuture, TypeRef,
};
use async_graphql::futures_util::stream;
use async_graphql_parser::parse_schema;
use async_graphql_parser::types::{
    BaseType, FieldDefinition, InputValueDefinition, Type, TypeKind, TypeSystemDefinition,
};

use super::{compatibility, introspection, resolve};

pub(super) const SDL: &str =
    include_str!("../../../../../libraries/core_libs/network/graphql/schema/schema.taraxa.graphql");

pub(super) fn build(chain_id: u64) -> Result<SchemaBuilder, SchemaError> {
    let document = parse_schema(SDL).map_err(|error| SchemaError(error.to_string()))?;
    let mut builder = Schema::build("Query", Some("Mutation"), Some("Subscription"))
        .extension(compatibility::ResolverCompatibility)
        .extension(introspection::IntrospectionCompatibility::new(&document));
    for definition in document.definitions {
        let TypeSystemDefinition::Type(definition) = definition else {
            continue;
        };
        let definition = definition.node;
        let name = definition.name.node.to_string();
        builder = match definition.kind {
            TypeKind::Scalar => builder.register(Scalar::new(name)),
            TypeKind::Object(object) if name == "Subscription" => {
                // The HTTP service exposes this type for introspection.
                let mut subscription = Subscription::new(name);
                for field in object.fields {
                    let field = field.node;
                    let field = SubscriptionField::new(
                        field.name.node.to_string(),
                        type_ref(&field.ty.node),
                        |_| {
                            SubscriptionFieldFuture::new(async {
                                Ok(stream::empty::<async_graphql::Result<async_graphql::Value>>())
                            })
                        },
                    );
                    subscription = subscription.field(field);
                }
                builder.register(subscription)
            }
            TypeKind::Object(object) => {
                let mut value = Object::new(&name);
                for field in object.fields {
                    value = value.field(object_field(name.clone(), field.node, chain_id));
                }
                if name == "Pending" {
                    // The engine uses unresolvable entities for type discovery
                    // without making them executable or enabling federation.
                    value = value.unresolvable("transactionCount");
                }
                builder.register(value)
            }
            TypeKind::InputObject(input) => {
                let mut value = InputObject::new(name);
                for field in input.fields {
                    value = value.field(input_value(field.node));
                }
                builder.register(value)
            }
            _ => {
                return Err(SchemaError(format!(
                    "Unsupported public GraphQL type {name}"
                )))
            }
        };
    }
    Ok(builder)
}

fn object_field(object: String, definition: FieldDefinition, chain_id: u64) -> Field {
    let name = definition.name.node.to_string();
    let keeps_filter_criteria = object == "Pending" && name == "transactionCount";
    let ty = &definition.ty.node;
    let nullable = ty.nullable;
    let bytes32 = matches!(&ty.base, BaseType::Named(name) if name == "Bytes32");
    let mut field = Field::new(name.clone(), type_ref(ty), move |context| {
        let result = match resolve::field(&object, &name, chain_id, &context) {
            Err(error) if nullable || bytes32 => {
                compatibility::field_error(&context, error);
                if nullable {
                    Ok(None)
                } else {
                    Ok(Some(async_graphql::dynamic::FieldValue::NULL))
                }
            }
            result => result,
        };
        FieldFuture::new(async move { result })
    });
    if keeps_filter_criteria {
        // The legacy introspection args field omits this internal dependency.
        field = field.argument(
            InputValue::new("filterCriteria", TypeRef::named("FilterCriteria")).deprecation(None),
        );
    }
    for argument in definition.arguments {
        field = field.argument(input_value(argument.node));
    }
    field
}

fn input_value(definition: InputValueDefinition) -> InputValue {
    let value = InputValue::new(
        definition.name.node.to_string(),
        type_ref(&definition.ty.node),
    );
    match definition.default_value {
        Some(default) => value.default_value(default.node),
        None => value,
    }
}

fn type_ref(ty: &Type) -> TypeRef {
    let base = match &ty.base {
        BaseType::Named(name) => TypeRef::named(name.to_string()),
        BaseType::List(item) => TypeRef::List(Box::new(type_ref(item))),
    };
    if ty.nullable {
        base
    } else {
        TypeRef::NonNull(Box::new(base))
    }
}
