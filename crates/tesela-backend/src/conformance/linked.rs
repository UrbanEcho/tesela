//! What an aggregate across links returns, whatever engine computes it.
//!
//! The data repeats on both sides of every rule, so an engine that joins and
//! then adds up gives a different answer.

use std::collections::BTreeMap;

use tesela_core::{Bits, Error, ExecutionContext, Principal, Value};
use tesela_ir::{Filter, LinkCondition, Record, Tolerance};

use super::cursor::{CursorFixture, fail, name, row};
use crate::{Aggregation, AggregationFunction, Backend, LinkedAggregate, LinkedKey, PlannedLink};

type Expected = (&'static [(Option<i64>, i64, i64)], bool);

fn rows(prefix: &str, values: &[(Option<i64>, i64)]) -> Vec<Record> {
    values
        .iter()
        .enumerate()
        .map(|(index, (a, b))| {
            let a = Some(a.map_or_else(Value::null, Value::integer));
            row(&format!("{prefix}-{index}"), a, Some(Value::integer(*b)))
        })
        .collect()
}

/// Check every plan the backend says it supports.
///
/// Uses the same seeding hook as [`verify_cursors`](super::verify_cursors).
pub fn verify_linked_aggregates(
    backend: &dyn Backend,
    fixture: &CursorFixture<'_>,
) -> Result<(), Error> {
    let context = ExecutionContext::trusted(Principal::new("conformance"), "conformance")?;
    let measured = name(&format!("{}_measured", fixture.object));
    let linked = name(&format!("{}_linked", fixture.object));
    let measured_rows = [
        (Some(1), 10),
        (Some(1), 20),
        (Some(2), 5),
        (None, 7),
        (Some(3), 1),
    ];
    let linked_rows = [
        (Some(1), 0),
        (Some(1), 0),
        (Some(2), 0),
        (Some(2), 1),
        (None, 1),
    ];
    (fixture.seed)(&measured, &rows("m", &measured_rows))?;
    (fixture.seed)(&linked, &rows("l", &linked_rows))?;

    let equal = LinkCondition::Equal {
        from: name("a"),
        to: name("a"),
    };
    let near = LinkCondition::Near {
        from: name("a"),
        to: name("a"),
        tolerance: Tolerance::Number(Bits::new(1.0)),
    };
    let plan = |condition: &LinkCondition, only: Option<i64>, grouped: bool| LinkedAggregate {
        object: measured.clone(),
        filter: None,
        group_by: Vec::new(),
        aggregations: vec![
            Aggregation {
                function: AggregationFunction::Count,
                property: None,
                alias: "rows".into(),
            },
            Aggregation {
                function: AggregationFunction::Sum,
                property: Some(name("b")),
                alias: "sum".into(),
            },
        ],
        links: vec![PlannedLink {
            link: name("linked"),
            parent: None,
            object: linked.clone(),
            matching: vec![condition.clone()],
            target_is_unique: false,
            filter: only.map(|value| Filter::eq(name("b"), Value::integer(value))),
            required: only.is_some(),
            group_by: grouped
                .then(|| LinkedKey {
                    property: name("b"),
                    alias: name("kind"),
                })
                .into_iter()
                .collect(),
        }],
    };
    // Group, records and sum; then whether some record is in several groups.
    let cases: [(LinkedAggregate, Expected); 5] = [
        (
            plan(&equal, None, true),
            (&[(None, 2, 8), (Some(0), 3, 35), (Some(1), 1, 5)], true),
        ),
        (plan(&equal, Some(0), true), (&[(Some(0), 3, 35)], false)),
        (plan(&equal, Some(1), false), (&[(None, 1, 5)], false)),
        (plan(&equal, None, false), (&[(None, 5, 43)], false)),
        (
            plan(&near, None, true),
            (&[(None, 1, 7), (Some(0), 4, 36), (Some(1), 4, 36)], true),
        ),
    ];
    for (plan, (groups, overlapping)) in cases {
        if !backend.supports_linked_aggregate(&plan) {
            continue;
        }
        let mut found = backend.linked_aggregate(&context, &plan)?;
        found
            .groups
            .sort_by(|left, right| left.get("kind").cmp(&right.get("kind")));
        let expected: Vec<BTreeMap<String, Value>> = groups
            .iter()
            .map(|(kind, rows, sum)| {
                let grouped = !plan.links[0].group_by.is_empty();
                let kind = kind.map_or_else(Value::null, Value::integer);
                grouped
                    .then(|| ("kind".to_owned(), kind))
                    .into_iter()
                    .chain([
                        ("rows".to_owned(), Value::integer(*rows)),
                        ("sum".to_owned(), Value::integer(*sum)),
                    ])
                    .collect()
            })
            .collect();
        if found.groups != expected || found.overlapping != overlapping {
            return Err(fail(format!(
                "{:?} returned {found:?}, expected {expected:?} with overlapping {overlapping}",
                plan.links
            )));
        }
    }
    Ok(())
}
