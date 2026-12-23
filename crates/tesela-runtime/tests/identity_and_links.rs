//! Objects with no key or a composite one, and links stated as matching rules.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value as Json, json};
use tesela_backend::{
    AggregateQuery, Aggregation, AggregationFunction, BindingsBuilder, MemoryBackend, Mutation,
    PolicyDecision, PolicyEngine, PolicyRequest, Query, Sort, SortDirection, TraversalQuery,
};
use tesela_core::{ApiName, Error, ErrorCode, ExecutionContext, Key, Principal, Value};
use tesela_ir::{Cursor, Filter, Page, Record, Spec};
use tesela_runtime::Runtime;
use tesela_runtime::capability::ToolExposure;

struct AllowAll;
impl PolicyEngine for AllowAll {
    fn evaluate(&self, _: &PolicyRequest<'_>) -> Result<PolicyDecision, Error> {
        Ok(PolicyDecision {
            allow: true,
            ..PolicyDecision::default()
        })
    }
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn name(value: &'static str) -> ApiName {
    ApiName::from(value)
}

fn property(api_name: &str, data_type: &str) -> Json {
    json!({"api_name": api_name, "data_type": data_type, "nullable": api_name != "zone" && api_name != "hour"})
}

/// Trips have no key; counts are identified by zone and hour together.
fn spec(links: Json) -> Result<Spec, serde_json::Error> {
    serde_json::from_value(json!({
        "version": "tesela.spec.v1",
        "object_types": [
            {"api_name": "trip", "properties": [
                property("origin", "string"), property("departure", "integer"),
                property("distance", "float"), property("shape", "geometry"),
            ]},
            {"api_name": "count", "primary_key": ["zone", "hour"], "properties": [
                property("zone", "string"), property("hour", "integer"),
                property("cars", "integer"), property("area", "geometry"),
            ]},
        ],
        "link_types": links,
    }))
}

struct Fixture {
    runtime: Arc<Runtime>,
    context: ExecutionContext,
}

fn values(pairs: Json) -> BTreeMap<ApiName, Value> {
    serde_json::from_value(pairs).expect("an object of values")
}

fn fixture(links: Json) -> Result<Fixture, Box<dyn std::error::Error>> {
    let backend = MemoryBackend::new();
    let mut bindings = BindingsBuilder::new();
    bindings
        .bind_object(name("trip"), backend.clone())
        .bind_object(name("count"), backend);
    let runtime = Runtime::builder(spec(links)?, bindings.build(), Arc::new(AllowAll)).build()?;
    let context = ExecutionContext::trusted(Principal::new("ana"), "identity")?;
    for (origin, departure) in [("a", 7), ("a", 7), ("a", 9), ("b", 7)] {
        let values = values(json!({"origin": origin, "departure": departure, "distance": 1.5}));
        runtime.mutate(&context, &name("trip"), Mutation::Create { values })?;
    }
    for (zone, hour) in [("a", 7), ("a", 8), ("a", 9), ("b", 7)] {
        let values = values(json!({"zone": zone, "hour": hour, "cars": hour * 10}));
        runtime.mutate(&context, &name("count"), Mutation::Create { values })?;
    }
    Ok(Fixture { runtime, context })
}

fn key(zone: &str, hour: i64) -> Key {
    Key::from(&Value::new(json!([zone, hour])))
}

fn code<T>(result: Result<T, Error>) -> Option<ErrorCode> {
    result.err().map(|error| error.code())
}

#[test]
fn records_without_a_key_are_kept_filtered_and_measured() -> TestResult {
    let Fixture { runtime, context } = fixture(json!([]))?;
    let trip = name("trip");
    let page = runtime.search(&context, &trip, Query::default())?.output;
    assert_eq!(page.records.len(), 4, "equal rows are not merged");
    assert!(page.records.iter().all(|row| row.primary_key.is_null()));
    assert!(!page.has_more());

    let query = AggregateQuery {
        filter: Some(Filter::eq(name("origin"), Value::string("a"))),
        aggregations: vec![Aggregation {
            function: AggregationFunction::Count,
            property: None,
            alias: "trips".into(),
        }],
        ..AggregateQuery::default()
    };
    let groups = runtime.aggregate(&context, &trip, query)?.output.groups;
    assert_eq!(groups[0]["trips"], Value::integer(3));
    Ok(())
}

#[test]
fn a_page_without_a_key_says_it_was_cut_and_offers_no_cursor() -> TestResult {
    let Fixture { runtime, context } = fixture(json!([]))?;
    for sort in [Vec::new(), ascending("departure")] {
        let query = Query {
            sort,
            limit: Some(2),
            ..Query::default()
        };
        let page = runtime.search(&context, &name("trip"), query)?.output;
        assert_eq!(page.records.len(), 2);
        assert!(page.truncated && page.next_cursor.is_none());
    }
    Ok(())
}

#[test]
fn records_without_a_key_cannot_be_addressed() -> TestResult {
    let Fixture { runtime, context } = fixture(json!([]))?;
    let trip = name("trip");
    let key = Key::string("a");
    let unsupported = Some(ErrorCode::UnsupportedCapability);
    assert_eq!(code(runtime.get(&context, &trip, &key)), unsupported);
    let delete = Mutation::Delete {
        primary_key: Key::Null,
        expected_revision: None,
        preconditions: Vec::new(),
    };
    let upsert = Mutation::Upsert {
        values: values(json!({"origin": "a"})),
        expected_revision: None,
        preconditions: Vec::new(),
    };
    let batch = Mutation::Batch {
        items: vec![delete.clone()],
    };
    for mutation in [delete, upsert, batch] {
        assert_eq!(code(runtime.mutate(&context, &trip, mutation)), unsupported);
    }
    let offered: Vec<String> = runtime
        .capabilities(&context, "")?
        .capabilities
        .into_iter()
        .filter(|item| item.exposure != ToolExposure::Hidden)
        .map(|item| item.name)
        .filter(|item| item.starts_with("trip."))
        .collect();
    assert_eq!(offered, ["trip.search", "trip.aggregate", "trip.create"]);
    Ok(())
}

#[test]
fn a_composite_key_addresses_changes_and_pages_records() -> TestResult {
    let Fixture { runtime, context } = fixture(json!([]))?;
    let count = name("count");
    let found = runtime.get(&context, &count, &key("a", 8))?.output;
    assert_eq!(found.get("cars"), Some(&Value::integer(80)));
    assert_eq!(
        serde_json::to_value(&found)?["primary_key"],
        json!(["a", 8])
    );
    assert_eq!(
        code(runtime.get(&context, &count, &Key::string("a"))),
        Some(ErrorCode::Validation),
        "part of a key names no record"
    );
    let update = Mutation::Update {
        primary_key: key("a", 8),
        values: values(json!({"cars": 5})),
        expected_revision: None,
        preconditions: Vec::new(),
    };
    runtime.mutate(&context, &count, update)?;
    let found = runtime.get(&context, &count, &key("a", 8))?.output;
    assert_eq!(found.get("cars"), Some(&Value::integer(5)));

    for sort in [Vec::new(), ascending("hour")] {
        let mut cursor = None;
        let mut seen = Vec::new();
        loop {
            let query = Query {
                sort: sort.clone(),
                limit: Some(1),
                cursor: cursor.take(),
                ..Query::default()
            };
            let page = runtime.search(&context, &count, query)?.output;
            seen.extend(page.records.into_iter().map(|row| row.primary_key));
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        seen.sort();
        assert_eq!(seen, [key("a", 7), key("a", 8), key("a", 9), key("b", 7)]);
    }
    Ok(())
}

fn ascending(property: &'static str) -> Vec<Sort> {
    vec![Sort {
        property: name(property),
        direction: SortDirection::Asc,
    }]
}

fn follow(fixture: &Fixture, link: &'static str, from: Key, limit: i32) -> Result<Page, Error> {
    follow_after(fixture, link, from, limit, None)
}

fn follow_after(
    fixture: &Fixture,
    link: &'static str,
    from: Key,
    limit: i32,
    cursor: Option<Cursor>,
) -> Result<Page, Error> {
    let query = TraversalQuery {
        source_pk: from,
        filter: None,
        sort: Vec::new(),
        limit: Some(limit),
        cursor,
        fields: None,
    };
    let execution = fixture
        .runtime
        .traverse(&fixture.context, &name(link), query)?;
    Ok(execution.output)
}

fn equal(from: &str, to: &str) -> Json {
    json!({"kind": "equal", "from": from, "to": to})
}

fn link(api_name: &str, from: &str, to: &str, matching: Json) -> Json {
    json!({"api_name": api_name, "from": from, "to": to, "matching": matching})
}

#[test]
fn a_link_matches_on_several_columns_without_a_resolver() -> TestResult {
    let both = json!([equal("zone", "origin"), equal("hour", "departure")]);
    let fixture = fixture(json!([
        link("trips", "count", "trip", both),
        link(
            "trips_of_zone",
            "count",
            "trip",
            json!([equal("zone", "origin")])
        ),
    ]))?;
    let page = follow(&fixture, "trips", key("a", 7), 10)?;
    assert_eq!(page.records.len(), 2, "both equal trips are linked");
    assert!(
        follow(&fixture, "trips", key("a", 8), 10)?
            .records
            .is_empty()
    );
    let cut = follow(&fixture, "trips_of_zone", key("a", 8), 2)?;
    assert_eq!(cut.records.len(), 2);
    assert!(cut.truncated && cut.next_cursor.is_none());
    Ok(())
}

#[test]
fn a_link_matches_within_a_tolerance() -> TestResult {
    let near = json!([
        equal("zone", "zone"),
        {"kind": "near", "from": "hour", "to": "hour", "tolerance": {"number": 1}},
    ]);
    let fixture = fixture(json!([link("around", "count", "count", near)]))?;
    let hours = |page: &Page| -> Vec<Option<Value>> {
        let hour = |row: &Record| row.get("hour").cloned();
        page.records.iter().map(hour).collect()
    };
    let page = follow(&fixture, "around", key("a", 7), 10)?;
    assert_eq!(hours(&page), [7, 8].map(|hour| Some(Value::integer(hour))));
    let first = follow(&fixture, "around", key("a", 8), 2)?;
    assert_eq!(hours(&first), [7, 8].map(|hour| Some(Value::integer(hour))));
    assert!(first.next_cursor.is_some());
    let rest = follow_after(&fixture, "around", key("a", 8), 2, first.next_cursor)?;
    assert_eq!(hours(&rest), [Some(Value::integer(9))]);
    assert!(rest.next_cursor.is_none());
    Ok(())
}

#[test]
fn a_rule_no_filter_can_answer_is_refused_rather_than_guessed() -> TestResult {
    let inside =
        json!([{"kind": "spatial", "from": "area", "to": "shape", "relation": "contains"}]);
    let fixture = fixture(json!([link("inside", "count", "trip", inside)]))?;
    assert_eq!(
        code(follow(&fixture, "inside", key("a", 7), 10)),
        Some(ErrorCode::UnsupportedCapability)
    );
    Ok(())
}

#[test]
fn what_a_link_may_repeat_comes_from_the_rule_or_the_declaration() -> TestResult {
    let whole_key = json!([equal("origin", "zone"), equal("departure", "hour")]);
    let mut declared = link(
        "declared",
        "trip",
        "count",
        json!([equal("origin", "zone")]),
    );
    declared["cardinality"] = json!("many_to_one");
    let fixture = fixture(json!([
        link("whole_key", "trip", "count", whole_key),
        link(
            "part_of_key",
            "trip",
            "count",
            json!([equal("origin", "zone")])
        ),
        declared,
    ]))?;
    let ontology = fixture.runtime.ontology();
    let unique = |link: &str| ontology.link_type(link).map(|link| link.target_is_unique());
    assert_eq!(unique("whole_key"), Some(true));
    assert_eq!(
        unique("part_of_key"),
        Some(false),
        "unknown means it may repeat"
    );
    assert_eq!(unique("declared"), Some(true));
    Ok(())
}

#[test]
fn rules_that_cannot_hold_are_rejected_when_compiled() -> TestResult {
    let negative =
        json!({"kind": "near", "from": "hour", "to": "departure", "tolerance": {"number": -1}});
    let in_time =
        json!({"kind": "near", "from": "hour", "to": "departure", "tolerance": {"seconds": 60}});
    let on_text = json!({"kind": "spatial", "from": "zone", "to": "shape", "relation": "within"});
    for (condition, expected) in [
        (equal("zone", "missing"), "not a property of 'trip'"),
        (equal("zone", "departure"), "does not apply"),
        (negative, "not a positive number"),
        (in_time, "does not apply"),
        (on_text, "does not apply"),
    ] {
        let spec = spec(json!([link("rule", "count", "trip", json!([condition]))]))?;
        let error = Runtime::builder(spec, BindingsBuilder::new().build(), Arc::new(AllowAll))
            .build()
            .err()
            .map(|error| format!("{error:?}"))
            .unwrap_or_default();
        assert!(error.contains(expected), "{expected}: {error}");
    }
    Ok(())
}

#[test]
fn keys_survive_a_json_round_trip() -> TestResult {
    for original in [Key::Null, Key::string("a"), key("a", 7)] {
        let record = Record::new(original, BTreeMap::new());
        let json = serde_json::to_string(&record)?;
        assert_eq!(serde_json::from_str::<Record>(&json)?, record);
    }
    Ok(())
}
