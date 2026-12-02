use super::*;

fn service() -> Graphql {
    let submit: Box<SubmitTransaction> = Box::new(|bytes| {
        if bytes == [0xab, 0xcd] {
            Ok([1; 32])
        } else {
            Err("fixture rejected the transaction".to_owned())
        }
    });
    Graphql {
        schema: schema::build(843).unwrap().data(submit).finish().unwrap(),
    }
}

#[tokio::test]
async fn raw_json_named_selection_and_variables() {
    let service = service();
    let chain_id = json!({"data":{"chainID":"0x34b"}});
    assert_eq!(
        service
            .execute(Some("application/graphql"), b"{ chainID }")
            .await,
        chain_id
    );
    assert_eq!(
        service
            .execute(Some("application/json"), br#"{"query":"{ chainID }"}"#)
            .await,
        chain_id
    );
    assert_eq!(
        service
            .execute(
                None,
                br#"{"query":"query First { chainID } query Second($show: Boolean!) { cid: chainID @include(if: $show) unused: chainID @skip(if: $show) }","operationName":"Second","variables":{"show":true}}"#,
            )
            .await,
        json!({"data":{"cid":"0x34b"}})
    );
}

#[tokio::test]
async fn accepts_legacy_json_envelope_extensions() {
    let service = service();
    let body =
        br#"{ /* legacy comment */ "query": "{ chainID }", "operationName": null, } trailing"#;
    assert_eq!(
        service.execute(None, body).await,
        json!({"data":{"chainID":"0x34b"}})
    );
}

#[tokio::test]
async fn invalid_input_keeps_data_and_error_fields() {
    let service = service();
    assert_eq!(
        service.execute(None, b"{}").await,
        error_response("Invalid request json data: Missing 'query' in graphql request")
    );
    assert_eq!(
        service
            .execute(None, br#"{"query":"{ chainID }","variables":null}"#)
            .await,
        error_response("Invalid request  json data: Variables object must be of map type")
    );
    assert_eq!(
        service
            .execute(Some("application/graphql"), b"{ fieldDoesNotExist }")
            .await,
        json!({
            "data": null,
            "errors": [{
                "message":"Undefined field type: Query name: fieldDoesNotExist",
                "locations":[{"line":1,"column":3}]
            }]
        })
    );
    assert_eq!(
        service.execute(Some("application/graphql"), b"{").await,
        error_response(
            "Unable to process request: GraphQL:1:2: Expected https://spec.graphql.org/October2021/#SelectionSet"
        ),
    );
    assert_eq!(
        service
            .execute(
                Some("application/graphql"),
                b"subscription {testSubscription}"
            )
            .await,
        json!({"data":null,"errors":[{"message":"Unexpected subscription","locations":[{"line":1,"column":1}]}]}),
    );
}

#[tokio::test]
async fn named_operation_reports_the_parent_of_undefined_fields() {
    let response = service()
        .execute(
            None,
            br#"{"query":"query A { chainID } query B { block { bad } }","operationName":"B"}"#,
        )
        .await;
    assert_eq!(
        response,
        json!({
            "data": null,
            "errors": [
                {"message":"Undefined field type: Block name: bad","locations":[{"line":1,"column":39}]},
                {"message":"Missing fields on non-scalar type: Block","locations":[{"line":1,"column":31}]}
            ]
        })
    );
}

#[tokio::test]
async fn introspection_keeps_roots_and_active_schema_fields() {
    let introspection = service()
        .execute(
            Some("application/graphql"),
            br#"{
              __schema { queryType { name } mutationType { name } subscriptionType { name } }
              query: __type(name:"Query") { fields { name } }
              block: __type(name:"Block") { fields { name } }
              long: __type(name:"Long") { name kind }
            }"#,
        )
        .await;
    assert_eq!(
        introspection["data"]["__schema"]["queryType"]["name"],
        "Query"
    );
    assert_eq!(
        introspection["data"]["__schema"]["mutationType"]["name"],
        "Mutation"
    );
    assert_eq!(
        introspection["data"]["__schema"]["subscriptionType"]["name"],
        "Subscription"
    );
    assert_eq!(
        introspection["data"]["long"],
        json!({"name":"Long","kind":"SCALAR"})
    );
    let fields = introspection["data"]["query"]["fields"].as_array().unwrap();
    let names: Vec<_> = fields
        .iter()
        .map(|field| field["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "block",
            "blocks",
            "transaction",
            "account",
            "gasPrice",
            "syncing",
            "chainID",
            "dagBlock",
            "dagBlocks",
            "periodDagBlocks",
            "nodeState"
        ]
    );
    assert!(
        introspection["data"]["block"]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field["name"] == "logs")
    );
}

#[tokio::test]
async fn submit_returns_owner_hash_and_wraps_rejection() {
    let service = service();
    let result = service
        .execute(
            Some("application/graphql"),
            br#"mutation {sendRawTransaction(data:"0xabcd")}"#,
        )
        .await;
    assert_eq!(
        result,
        json!({"data":{"sendRawTransaction": format!("0x{}", "01".repeat(32))}})
    );
    let result = service
        .execute(
            Some("application/graphql"),
            br#"mutation {rejected:sendRawTransaction(data:"0xcd")}"#,
        )
        .await;
    assert_eq!(
        result,
        json!({
            "data":{"rejected":null},
            "errors":[{
                "message":"Field error name: rejected unknown error: Transaction is rejected.\nRLP: 0xcd\nReason: fixture rejected the transaction",
                "locations":[{"line":1,"column":11}],
                "path":["rejected"]
            }]
        })
    );
}

#[tokio::test]
async fn introspection_includes_types_without_a_public_resolver() {
    let service = service();
    let result = service
        .execute(
            Some("application/graphql"),
            br#"{
              __schema { types { name } }
              pending: __type(name:"Pending") {
                name kind description
                fields(includeDeprecated: true) { name args { name } }
              }
              filter: __type(name:"FilterCriteria") {
                name kind description
                inputFields { name }
              }
            }"#,
        )
        .await;
    assert!(result.get("errors").is_none(), "{result}");
    let types = result["data"]["__schema"]["types"].as_array().unwrap();
    assert!(types.iter().any(|ty| ty["name"] == "Pending"));
    assert!(types.iter().any(|ty| ty["name"] == "FilterCriteria"));
    assert!(!types.iter().any(|ty| ty["name"] == "_Entity"));
    assert!(!types.iter().any(|ty| ty["name"] == "_Service"));
    assert_eq!(
        result["data"]["pending"],
        json!({
            "name":"Pending", "kind":"OBJECT", "description":null,
            "fields":[
                {"name":"transactionCount","args":[]},
                {"name":"transactions","args":[]},
                {"name":"account","args":[{"name":"address"}]},
                {"name":"call","args":[{"name":"data"}]},
                {"name":"estimateGas","args":[{"name":"data"}]}
            ]
        })
    );
    assert_eq!(
        result["data"]["filter"],
        json!({
            "name":"FilterCriteria", "kind":"INPUT_OBJECT", "description":null,
            "inputFields":[{"name":"fromBlock"},{"name":"toBlock"},{"name":"addresses"},{"name":"topics"}]
        })
    );

    for query in [
        "{ _service { sdl } }",
        r#"{ _entities(representations: [{}]) { __typename } }"#,
        "{ ... on Pending { transactionCount(filterCriteria: {}) } }",
        r#"{ __type(name:"Pending") { fields { args(includeDeprecated:true) { name } } } }"#,
    ] {
        let result = service
            .execute(Some("application/graphql"), query.as_bytes())
            .await;
        assert_eq!(result["data"], Value::Null, "{query}: {result}");
        assert!(!result["errors"].as_array().unwrap().is_empty());
    }
}

#[tokio::test]
async fn introspection_keeps_legacy_schema_order_and_directive_metadata() {
    let result = service()
        .execute(
            Some("application/graphql"),
            br#"{
              __schema {
                description
                types { name description }
                directives { name locations description }
              }
            }"#,
        )
        .await;
    assert!(result.get("errors").is_none(), "{result}");
    let schema = &result["data"]["__schema"];
    assert_eq!(schema["description"], Value::Null);
    let types = schema["types"].as_array().unwrap();
    let names: Vec<_> = types
        .iter()
        .map(|ty| ty["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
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
            "Bytes32",
            "Address",
            "Bytes",
            "BigInt",
            "Long",
            "BlockFilterCriteria",
            "CallData",
            "FilterCriteria",
            "Account",
            "Log",
            "Transaction",
            "DagBlock",
            "Block",
            "CallResult",
            "SyncState",
            "Pending",
            "CurrentState",
            "Query",
            "Mutation",
            "Subscription",
        ]
    );
    assert!(
        types[..5]
            .iter()
            .filter(|ty| ty["name"] != "ID")
            .all(|ty| ty["description"] == "Built-in type")
    );
    assert!(types[5..].iter().all(|ty| ty["description"].is_null()));
    assert_eq!(
        schema["directives"],
        json!([
            {"name":"skip","description":null,"locations":["FIELD","FRAGMENT_SPREAD","INLINE_FRAGMENT"]},
            {"name":"include","description":null,"locations":["FIELD","FRAGMENT_SPREAD","INLINE_FRAGMENT"]},
            {"name":"deprecated","description":null,"locations":["FIELD_DEFINITION","ENUM_VALUE"]},
            {"name":"specifiedBy","description":null,"locations":["SCALAR"]}
        ])
    );
}
