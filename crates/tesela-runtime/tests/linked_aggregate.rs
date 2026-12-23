//! Aggregates across links: right figures, the caller's policy and clear limits.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Value as Json, json};
use tesela_backend::{
    AggregateQuery, Backend, BindingsBuilder, MemoryBackend, PolicyDecision, PolicyEngine,
    PolicyRequest,
};
use tesela_core::{ApiName, Error, ErrorCode, ExecutionContext, Key, Principal, Value};
use tesela_ir::{AggregateResult, Filter, Record, Spec};
use tesela_runtime::Runtime;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn name(value: &str) -> ApiName {
    ApiName::new_unchecked(value)
}

/// Hides a property of zones, and zones outside the caller's scope.
#[derive(Default)]
struct Policy {
    hidden: Option<&'static str>,
    zones: Option<Filter>,
    denied: Option<&'static str>,
}

impl PolicyEngine for Policy {
    fn evaluate(&self, request: &PolicyRequest<'_>) -> Result<PolicyDecision, Error> {
        let on_zones = request.resource.as_str() == "zone";
        Ok(PolicyDecision {
            allow: Some(request.resource.as_str()) != self.denied,
            redactions: self
                .hidden
                .filter(|_| on_zones)
                .map(name)
                .into_iter()
                .collect(),
            row_filter: self.zones.clone().filter(|_| on_zones),
            ..PolicyDecision::default()
        })
    }
}

/// Trips have no key and reach zones by code, which repeats; zones reach towns.
fn spec() -> Result<Spec, serde_json::Error> {
    let property = |name: &str, data_type: &str| json!({"api_name": name, "data_type": data_type, "nullable": name != "id"});
    let link = |name: &str, from: &str, to: &str, matching: Json| json!({"api_name": name, "from": from, "to": to, "matching": matching});
    let equal = |from: &str, to: &str| json!({"kind": "equal", "from": from, "to": to});
    serde_json::from_value(json!({
        "version": "tesela.spec.v1",
        "object_types": [
            {"api_name": "trip", "properties": [
                property("origin", "integer"), property("mode", "integer"),
                property("cars", "integer"), property("path", "geometry"),
            ]},
            {"api_name": "zone", "primary_key": ["id"], "properties": [
                property("id", "integer"), property("code", "integer"),
                property("town", "integer"), property("use", "integer"),
                property("area", "geometry"),
            ]},
            {"api_name": "town", "primary_key": ["id"], "properties": [
                property("id", "integer"), property("size", "integer"),
            ]},
        ],
        "link_types": [
            link("origin_zone", "trip", "zone", json!([equal("origin", "code")])),
            link("near_zone", "trip", "zone", json!([
                {"kind": "near", "from": "origin", "to": "code", "tolerance": {"number": 1}},
            ])),
            link("town", "zone", "town", json!([equal("town", "id")])),
            link("crosses", "trip", "zone", json!([
                {"kind": "spatial", "from": "path", "to": "area", "relation": "intersects"},
            ])),
        ],
    }))
}

type Row = BTreeMap<ApiName, Value>;

struct City {
    trips: Vec<Row>,
    zones: Vec<Row>,
    towns: Vec<Row>,
}

fn row(pairs: &[(&str, Option<u64>)]) -> Row {
    pairs
        .iter()
        .map(|(property, value)| (name(property), Value::new(json!(value))))
        .collect()
}

impl City {
    /// Small domains on purpose, so codes repeat, miss and are null.
    fn random(mut seed: u64) -> Self {
        let mut next = |bound: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let value = (seed >> 33) % (bound + 1);
            (value < bound).then_some(value)
        };
        let trips = (0..30)
            .map(|_| row(&[("origin", next(6)), ("mode", next(2)), ("cars", next(9))]))
            .collect();
        let zones = (0..8)
            .map(|id| {
                row(&[
                    ("id", Some(id)),
                    ("code", next(6)),
                    ("town", next(3)),
                    ("use", next(2)),
                ])
            })
            .collect();
        let towns = (0..2)
            .map(|id| row(&[("id", Some(id)), ("size", next(2))]))
            .collect();
        Self {
            trips,
            zones,
            towns,
        }
    }

    /// `together` puts everything in one backend, which then answers alone.
    fn runtime(&self, together: bool, policy: Policy, held: usize) -> Result<Arc<Runtime>, Error> {
        let context = context()?;
        let shared = MemoryBackend::new();
        let mut bindings = BindingsBuilder::new();
        for (object, rows) in [
            ("trip", &self.trips),
            ("zone", &self.zones),
            ("town", &self.towns),
        ] {
            let backend = if together {
                shared.clone()
            } else {
                MemoryBackend::new()
            };
            for values in rows {
                let key = values.get("id").map_or(Key::Null, Key::from);
                backend.create(&context, &name(object), key, values.clone())?;
            }
            bindings.bind_object(name(object), backend);
        }
        let spec = spec().map_err(|error| Error::validation(error.to_string()))?;
        Runtime::builder(spec, bindings.build(), Arc::new(policy))
            .max_query_limit(3)
            .max_held_rows(held)
            .build()
    }
}

fn context() -> Result<ExecutionContext, Error> {
    ExecutionContext::trusted(Principal::new("ana"), "linked")
}

fn question(links: Json) -> Result<AggregateQuery, serde_json::Error> {
    serde_json::from_value(json!({
        "aggregations": [
            {"function": "count", "alias": "trips"},
            {"function": "sum", "property": "cars", "alias": "cars"},
        ],
        "links": links,
    }))
}

fn ask(runtime: &Runtime, links: Json) -> Result<AggregateResult, Box<dyn std::error::Error>> {
    let query = question(links)?;
    Ok(runtime.aggregate(&context()?, &name("trip"), query)?.output)
}

fn code(result: Result<AggregateResult, Box<dyn std::error::Error>>) -> Option<ErrorCode> {
    let error = result.err()?;
    error.downcast_ref::<Error>().map(Error::code)
}

fn number(row: &Row, property: &str) -> Option<i64> {
    row.get(property).and_then(Value::as_i64)
}

/// Trips and cars by zone use and town size.
type Totals = BTreeMap<(Value, Value), (i64, i64)>;

/// Every trip with the set of zone uses and town sizes it reaches, one pair of
/// loops per link and nothing shared with the implementation.
fn by_hand(city: &City, near: bool, only_use: Option<i64>) -> (Totals, bool) {
    let mut totals = Totals::new();
    let mut overlapping = false;
    for trip in &city.trips {
        let mut groups = BTreeSet::new();
        for zone in &city.zones {
            let (Some(origin), Some(code)) = (number(trip, "origin"), number(zone, "code")) else {
                continue;
            };
            let linked = if near {
                (origin - code).abs() <= 1
            } else {
                origin == code
            };
            if !linked || only_use.is_some_and(|only| number(zone, "use") != Some(only)) {
                continue;
            }
            let town = number(zone, "town");
            let size = city
                .towns
                .iter()
                .find(|item| town.is_some() && number(item, "id") == town)
                .and_then(|town| town.get("size").cloned())
                .unwrap_or_default();
            groups.insert((zone["use"].clone(), size));
        }
        if groups.is_empty() && only_use.is_none() {
            groups.insert((Value::null(), Value::null()));
        }
        overlapping |= groups.len() > 1;
        for group in groups {
            let total: &mut (i64, i64) = totals.entry(group).or_default();
            total.0 += 1;
            total.1 += number(trip, "cars").unwrap_or(0);
        }
    }
    (totals, overlapping)
}

#[test]
fn figures_match_a_count_by_hand_in_any_engine() -> TestResult {
    let mut repeated = 0;
    for seed in 0..60 {
        let city = City::random(seed);
        for (link, near) in [("origin_zone", false), ("near_zone", true)] {
            for only in [None, Some(1)] {
                let filter =
                    only.map(|only: i64| json!({"op": "eq", "field": "use", "value": only}));
                let links = json!([
                    {"through": [link], "filter": filter, "group_by": [{"property": "use", "alias": "use"}]},
                    {"through": [link, "town"], "group_by": [{"property": "size", "alias": "size"}]},
                ]);
                let (expected, overlapping) = by_hand(&city, near, only);
                repeated += usize::from(overlapping);
                for together in [true, false] {
                    let runtime = city.runtime(together, Policy::default(), 1_000)?;
                    let found = ask(&runtime, links.clone())?;
                    let groups: BTreeMap<_, _> = found
                        .groups
                        .iter()
                        .map(|group| {
                            let figure = |column: &str| group[column].as_i64().unwrap_or(0);
                            let key = (group["use"].clone(), group["size"].clone());
                            (key, (figure("trips"), figure("cars")))
                        })
                        .collect();
                    assert_eq!(groups, expected, "seed {seed}, {link}, only {only:?}");
                    assert_eq!(found.overlapping, overlapping, "seed {seed}, {link}");
                }
            }
        }
    }
    assert!(repeated > 50, "the data exercises repeats");
    Ok(())
}

#[test]
fn a_policy_on_the_linked_object_holds_in_any_engine() -> TestResult {
    let city = City::random(3);
    let by_use =
        json!([{"through": ["origin_zone"], "group_by": [{"property": "use", "alias": "use"}]}]);
    let by_hidden =
        json!([{"through": ["origin_zone"], "filter": {"op": "eq", "field": "use", "value": 1}}]);
    for together in [true, false] {
        let policy = Policy {
            zones: Some(Filter::eq(name("use"), Value::integer(0))),
            ..Policy::default()
        };
        let found = ask(&*city.runtime(together, policy, 1_000)?, by_use.clone())?;
        let uses: Vec<Option<i64>> = found
            .groups
            .iter()
            .map(|group| group["use"].as_i64())
            .collect();
        assert_eq!(uses, [None, Some(0)], "zones out of scope do not exist");
        assert_eq!(
            found
                .groups
                .iter()
                .filter_map(|group| group["trips"].as_i64())
                .sum::<i64>(),
            30,
            "and their trips are still counted"
        );
        for links in [&by_use, &by_hidden] {
            let policy = Policy {
                hidden: Some("use"),
                ..Policy::default()
            };
            let runtime = city.runtime(together, policy, 1_000)?;
            assert_eq!(
                code(ask(&runtime, links.clone())),
                Some(ErrorCode::PolicyDenied)
            );
        }
        for denied in ["zone", "origin_zone"] {
            let policy = Policy {
                denied: Some(denied),
                ..Policy::default()
            };
            let runtime = city.runtime(together, policy, 1_000)?;
            assert_eq!(
                code(ask(&runtime, by_use.clone())),
                Some(ErrorCode::PolicyDenied)
            );
        }
    }
    Ok(())
}

#[test]
fn what_cannot_be_answered_is_refused() -> TestResult {
    let city = City::random(1);
    let runtime = city.runtime(false, Policy::default(), 1_000)?;
    let path = |links: Json| json!([{"through": links}]);
    let twice = json!([{"through": ["origin_zone"]}, {"through": ["origin_zone"]}]);
    let taken =
        json!([{"through": ["origin_zone"], "group_by": [{"property": "use", "alias": "cars"}]}]);
    for (links, expected) in [
        (path(json!(["town"])), ErrorCode::Validation),
        (path(json!([])), ErrorCode::Validation),
        (path(json!(["nowhere"])), ErrorCode::UnknownLink),
        (twice, ErrorCode::Validation),
        (taken, ErrorCode::Validation),
        (path(json!(["crosses"])), ErrorCode::UnsupportedCapability),
    ] {
        assert_eq!(
            code(ask(&runtime, links.clone())),
            Some(expected),
            "{links}"
        );
    }
    // Eight zones or thirty trips do not fit in seven held rows.
    let small = city.runtime(false, Policy::default(), 7)?;
    let refused = ask(&small, path(json!(["origin_zone"])));
    assert_eq!(code(refused), Some(ErrorCode::UnsupportedCapability));
    Ok(())
}

#[test]
fn the_plan_says_who_answers_and_carries_the_policy() -> TestResult {
    let city = City::random(1);
    let only_homes = Filter::eq(name("use"), Value::integer(0));
    let explain = |together, link: &str| -> Result<_, Box<dyn std::error::Error>> {
        let policy = Policy {
            zones: Some(only_homes.clone()),
            ..Policy::default()
        };
        let query = question(json!([{"through": [link]}]))?;
        let runtime = city.runtime(together, policy, 1_000)?;
        Ok(runtime.explain_linked_aggregate(&context()?, &name("trip"), query)?)
    };
    let native = explain(true, "origin_zone")?;
    assert_eq!(native.backend.as_deref(), Some("memory"));
    assert_eq!(native.plan.links[0].filter, Some(only_homes.clone()));
    assert!(!native.plan.links[0].target_is_unique);
    let here = explain(false, "origin_zone")?;
    assert_eq!((here.backend, here.refusal), (None, None));
    assert!(explain(true, "crosses")?.refusal.is_some());
    Ok(())
}

#[test]
fn a_plan_survives_a_json_round_trip() -> TestResult {
    let city = City::random(1);
    let query = question(
        json!([{"through": ["near_zone", "town"], "filter": {"op": "is_not_null", "field": "size"}}]),
    )?;
    let runtime = city.runtime(true, Policy::default(), 1_000)?;
    let plan = runtime
        .explain_linked_aggregate(&context()?, &name("trip"), query)?
        .plan;
    assert!(plan.links.iter().all(|link| link.required));
    let json = serde_json::to_string(&plan)?;
    assert_eq!(
        serde_json::from_str::<tesela_backend::LinkedAggregate>(&json)?,
        plan
    );
    let record = Record::new(Key::Null, BTreeMap::new());
    assert_eq!(serde_json::from_str::<Record>("{}")?, record);
    Ok(())
}
