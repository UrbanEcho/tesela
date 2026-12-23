//! A property hidden from a caller cannot be inferred through any operation.

use std::collections::BTreeMap;
use std::sync::Arc;

use tesela_backend::{
    ActionRequest, AggregateQuery, Aggregation, AggregationFunction, Backend, BindingsBuilder,
    FnActionExecutor, MemoryBackend, Mutation, PolicyDecision, PolicyEngine, PolicyRequest, Query,
    Sort, SortDirection, TraversalQuery,
};
use tesela_core::{
    ApiName, DataType, Error, ErrorCode, ExecutionContext, Key, LinkCardinality, Principal, Value,
};
use tesela_ir::{ActionResult, Filter, LinkType, ObjectType, Property, Spec};
use tesela_runtime::Runtime;

fn name(value: &'static str) -> ApiName {
    ApiName::from(value)
}

/// Hides one property and scopes rows with that same property.
struct Hide(&'static str);
impl PolicyEngine for Hide {
    fn evaluate(&self, request: &PolicyRequest<'_>) -> Result<PolicyDecision, Error> {
        let object = matches!(request.resource.as_str(), "person" | "visit");
        Ok(PolicyDecision {
            allow: true,
            redactions: vec![name(self.0)],
            row_filter: object.then(|| Filter::is_not_null(name("email"))),
            ..PolicyDecision::default()
        })
    }
}

fn runtime(hidden: &'static str) -> Result<(Arc<Runtime>, ExecutionContext), Error> {
    let mut spec = Spec::default();
    let properties = ["id", "email", "person_id"].map(|property| Property {
        api_name: name(property),
        display: None,
        description: None,
        data_type: DataType::String,
        nullable: Some(property != "id"),
        default: None,
        allowed_values: None,
        tags: Vec::new(),
    });
    for object in ["person", "visit"] {
        spec.upsert_object_type(ObjectType {
            api_name: name(object),
            display: None,
            description: None,
            primary_key: vec![name("id")],
            properties: properties.to_vec(),
            traits: Vec::new(),
            tags: Vec::new(),
            deprecated_at: None,
        });
    }
    spec.upsert_link_type(LinkType {
        api_name: name("visits"),
        display: None,
        from: name("person"),
        to: name("visit"),
        matching: Vec::new(),
        cardinality: Some(LinkCardinality::OneToMany),
        inverse: None,
        deprecated_at: None,
    });
    let action = serde_json::json!({"api_name": "greet", "subject": "person"});
    spec.upsert_action(
        serde_json::from_value(action).map_err(|error| Error::validation(error.to_string()))?,
    );
    let backend = MemoryBackend::new();
    backend.bind_link(name("visits"), name("person_id"));
    let context = ExecutionContext::trusted(Principal::new("alice"), "redaction")?
        .with_approvals(vec![name("greet")]);
    for object in ["person", "visit"] {
        let values: BTreeMap<_, _> = [("id", "a"), ("email", "a@test"), ("person_id", "a")]
            .map(|(property, value)| (name(property), Value::string(value)))
            .into();
        backend.create(&context, &name(object), Key::string("a"), values)?;
    }
    let mut bindings = BindingsBuilder::new();
    bindings
        .bind_object(name("person"), backend.clone())
        .bind_object(name("visit"), backend.clone())
        .bind_link(name("visits"), backend)
        .bind_action(
            name("greet"),
            FnActionExecutor::new(|_, _| {
                Ok(ActionResult {
                    status: "success".into(),
                    output: None,
                    error: None,
                    run_id: None,
                })
            }),
        );
    let runtime = Runtime::builder(spec, bindings.build(), Arc::new(Hide(hidden))).build()?;
    Ok((runtime, context))
}

fn guess(property: &'static str) -> Filter {
    Filter::eq(name(property), Value::string("a@test"))
}

fn sorted(property: &'static str) -> Vec<Sort> {
    vec![Sort {
        property: name(property),
        direction: SortDirection::Asc,
    }]
}

fn total(function: AggregationFunction, property: &'static str) -> AggregateQuery {
    AggregateQuery {
        aggregations: vec![Aggregation {
            function,
            property: Some(name(property)),
            alias: "out".into(),
        }],
        ..AggregateQuery::default()
    }
}

fn traversal(filter: Option<Filter>, sort: Vec<Sort>) -> TraversalQuery {
    TraversalQuery {
        source_pk: Key::string("a"),
        filter,
        sort,
        limit: None,
        cursor: None,
        fields: None,
    }
}

/// Try every operation that takes a property from the caller, naming
/// `property`, and return the outcome of each.
fn probes(
    runtime: &Runtime,
    context: &ExecutionContext,
    property: &'static str,
) -> Vec<(&'static str, Result<(), Error>)> {
    let person = name("person");
    let nested = Filter::negate(Filter::or(vec![
        Filter::is_null(name("id")),
        guess(property),
    ]));
    let search = |query| runtime.search(context, &person, query).map(drop);
    let filtered = |filter| Query {
        filter: Some(filter),
        ..Query::default()
    };
    let aggregate = |query| runtime.aggregate(context, &person, query).map(drop);
    let mutate = |mutation| runtime.mutate(context, &person, mutation).map(drop);
    let update = || Mutation::Update {
        primary_key: Key::string("a"),
        values: BTreeMap::new(),
        expected_revision: None,
        preconditions: vec![guess(property)],
    };
    let traverse =
        |filter, sort| runtime.traverse(context, &name("visits"), traversal(filter, sort));
    use AggregationFunction::{Count, Max, Min};
    vec![
        ("search filter", search(filtered(guess(property)))),
        ("nested filter", search(filtered(nested))),
        (
            "search sort",
            search(Query {
                sort: sorted(property),
                ..Query::default()
            }),
        ),
        (
            "explain",
            runtime
                .explain(context, &person, &filtered(guess(property)))
                .map(drop),
        ),
        ("count", aggregate(total(Count, property))),
        ("min", aggregate(total(Min, property))),
        ("max", aggregate(total(Max, property))),
        (
            "group",
            aggregate(AggregateQuery {
                group_by: vec![name(property)],
                ..AggregateQuery::default()
            }),
        ),
        (
            "aggregate filter",
            aggregate(AggregateQuery {
                filter: Some(guess(property)),
                ..AggregateQuery::default()
            }),
        ),
        ("update precondition", mutate(update())),
        (
            "traverse filter",
            traverse(Some(guess(property)), Vec::new()).map(drop),
        ),
        ("traverse sort", traverse(None, sorted(property)).map(drop)),
        (
            "action precondition",
            runtime
                .execute_action(
                    context,
                    ActionRequest {
                        action: name("greet"),
                        input: Value::new(serde_json::json!({"id": "a"})),
                        run_id: None,
                        expected_revision: None,
                        preconditions: vec![guess(property)],
                    },
                )
                .map(drop),
        ),
    ]
}

#[test]
fn no_operation_accepts_a_hidden_property() -> Result<(), Error> {
    let (hiding, context) = runtime("email")?;
    for (probe, outcome) in probes(&hiding, &context, "email") {
        let error = outcome.expect_err(probe);
        assert!(error.is(ErrorCode::PolicyDenied), "{probe}: {error}");
        assert!(!error.message().contains("a@test"), "{probe}: {error}");
    }
    // The same probes pass for a caller that may read the property.
    let (open, context) = runtime("person_id")?;
    for (probe, outcome) in probes(&open, &context, "email") {
        // The nested probe excludes the only row; that is not an error.
        outcome.unwrap_or_else(|error| panic!("{probe}: {error}"));
    }
    Ok(())
}

#[test]
fn the_policy_may_scope_rows_by_a_property_it_hides() -> Result<(), Error> {
    let (runtime, context) = runtime("email")?;
    let person = name("person");
    let page = runtime.search(&context, &person, Query::default())?.output;
    assert_eq!(page.records.len(), 1);
    assert!(!page.records[0].values.contains_key("email"));
    let count = AggregateQuery {
        aggregations: vec![Aggregation {
            function: AggregationFunction::Count,
            property: None,
            alias: "n".into(),
        }],
        ..AggregateQuery::default()
    };
    let groups = runtime.aggregate(&context, &person, count)?.output.groups;
    assert_eq!(groups[0]["n"], Value::integer(1));
    Ok(())
}

#[test]
fn a_mutation_returns_the_record_without_hidden_properties() -> Result<(), Error> {
    let (runtime, context) = runtime("email")?;
    let updated = runtime.mutate(
        &context,
        &name("person"),
        Mutation::Update {
            primary_key: Key::string("a"),
            values: [(name("person_id"), Value::string("b"))].into(),
            expected_revision: None,
            preconditions: Vec::new(),
        },
    )?;
    let record = updated.output.record.expect("the backend returns it");
    assert_eq!(record.get_str("person_id"), Some("b"));
    assert!(!record.values.contains_key("email"));
    Ok(())
}

#[test]
fn a_hidden_key_hides_the_records_but_not_their_count() -> Result<(), Error> {
    let (runtime, context) = runtime("id")?;
    let person = name("person");
    let denied = |result: Result<(), Error>| {
        assert!(result.is_err_and(|error| error.is(ErrorCode::PolicyDenied)));
    };
    denied(
        runtime
            .search(&context, &person, Query::default())
            .map(drop),
    );
    denied(runtime.get(&context, &person, &Key::string("a")).map(drop));
    denied(
        runtime
            .traverse(&context, &name("visits"), traversal(None, Vec::new()))
            .map(drop),
    );
    let count = total(AggregationFunction::Count, "email");
    let groups = runtime.aggregate(&context, &person, count)?.output.groups;
    assert_eq!(groups[0]["out"], Value::integer(1));
    Ok(())
}

#[test]
fn the_catalog_does_not_offer_hidden_properties() -> Result<(), Error> {
    let (runtime, context) = runtime("email")?;
    let catalog = runtime.capabilities(&context, "")?;
    for (capability, field) in [
        ("person.search", "fields"),
        ("person.aggregate", "group_by"),
    ] {
        let schema = &catalog
            .capabilities
            .iter()
            .find(|item| item.name == capability)
            .expect("offered")
            .input_schema;
        let names = &schema["properties"][field]["items"]["enum"];
        assert_eq!(
            names,
            &serde_json::json!(["id", "person_id"]),
            "{capability}"
        );
    }
    Ok(())
}

#[test]
fn an_aggregate_that_cannot_be_right_is_rejected() -> Result<(), Error> {
    let (runtime, context) = runtime("person_id")?;
    let mut twice = total(AggregationFunction::Count, "email");
    twice.group_by = vec![name("id")];
    twice.aggregations[0].alias = "id".into();
    let mut nameless = total(AggregationFunction::Sum, "email");
    nameless.aggregations[0].property = None;
    for (case, query) in [
        ("sum of text", total(AggregationFunction::Sum, "email")),
        (
            "unknown property",
            total(AggregationFunction::Max, "missing"),
        ),
        ("two columns with one name", twice),
        ("sum of nothing", nameless),
    ] {
        assert!(
            runtime.aggregate(&context, &name("person"), query).is_err(),
            "{case}"
        );
    }
    Ok(())
}
