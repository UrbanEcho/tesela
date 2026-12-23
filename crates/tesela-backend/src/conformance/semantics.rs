//! What a filter selects and an aggregate returns, whatever engine decides it.
//!
//! The expectations are written out, not computed by Tesela's own engine, so
//! the same table judges the in-memory engine and every native adapter.

use tesela_core::{Error, ExecutionContext, FilterOp, Key, Principal, Value};
use tesela_ir::{Filter, Record};

use super::cursor::{CursorFixture, fail, name, row};
use crate::{AggregateQuery, Aggregation, AggregationFunction, Backend, Query};

/// An integer that a float cannot represent.
const EXACT: i64 = 9_007_199_254_740_993;

/// `r-0` omits `a`, `r-1` holds null, the others hold -1, 2, 2 and [`EXACT`].
fn rows() -> Vec<Record> {
    let numbers = [
        None,
        Some(Value::null()),
        Some(Value::integer(-1)),
        Some(Value::integer(2)),
        Some(Value::integer(2)),
        Some(Value::integer(EXACT)),
    ];
    numbers
        .into_iter()
        .enumerate()
        .map(|(index, a)| {
            let group = i64::from(index >= 3);
            row(&format!("r-{index}"), a, Some(Value::integer(group)))
        })
        .collect()
}

fn on_a(op: FilterOp, value: Option<i64>, values: &[i64]) -> Filter {
    Filter {
        op,
        field: Some(name("a")),
        value: value.map(Value::integer),
        values: values.iter().copied().map(Value::integer).collect(),
        args: Vec::new(),
    }
}

/// Every filter with the rows it must select, by index.
fn filters() -> Vec<(Filter, &'static [usize])> {
    let one = |op, value| on_a(op, Some(value), &[]);
    let many = |op, values: &[i64]| on_a(op, None, values);
    let is_null = Filter::is_null(name("a"));
    vec![
        (one(FilterOp::Eq, 2), &[3, 4]),
        (one(FilterOp::Eq, EXACT), &[5]),
        (one(FilterOp::Eq, EXACT - 1), &[]),
        (one(FilterOp::Ne, 2), &[2, 5]),
        (one(FilterOp::Lt, 2), &[2]),
        (one(FilterOp::Lte, 2), &[2, 3, 4]),
        (one(FilterOp::Gt, -1), &[3, 4, 5]),
        (one(FilterOp::Gte, -1), &[2, 3, 4, 5]),
        (many(FilterOp::In, &[-1, 7]), &[2]),
        (many(FilterOp::NotIn, &[-1, 7]), &[3, 4, 5]),
        (many(FilterOp::Between, &[-1, 2]), &[2, 3, 4]),
        (is_null.clone(), &[0, 1]),
        (Filter::is_not_null(name("a")), &[2, 3, 4, 5]),
        // Negation leaves undecided rows out.
        (Filter::negate(one(FilterOp::Eq, 2)), &[2, 5]),
        (Filter::negate(one(FilterOp::Lt, 2)), &[3, 4, 5]),
        (Filter::negate(is_null.clone()), &[2, 3, 4, 5]),
        (
            Filter::or(vec![is_null.clone(), one(FilterOp::Eq, 2)]),
            &[0, 1, 3, 4],
        ),
        (
            Filter::negate(Filter::and(vec![one(FilterOp::Eq, 2), is_null])),
            &[2, 3, 4, 5],
        ),
    ]
}

/// Check filters and, when the backend offers them, aggregates.
///
/// Uses the same seeding hook as [`verify_cursors`](super::verify_cursors).
pub fn verify_semantics(backend: &dyn Backend, fixture: &CursorFixture<'_>) -> Result<(), Error> {
    let capabilities = backend.capabilities();
    let context = ExecutionContext::trusted(Principal::new("conformance"), "conformance")?;
    let object = name(&format!("{}_semantics", fixture.object));
    (fixture.seed)(&object, &rows())?;
    if capabilities.search {
        for (filter, expected) in filters() {
            let query = Query {
                filter: Some(filter),
                limit: Some(100),
                ..Query::default()
            };
            let found: Vec<Key> = backend
                .search(&context, &object, &query)?
                .records
                .into_iter()
                .map(|record| record.primary_key)
                .collect();
            let expected: Vec<Key> = expected
                .iter()
                .map(|index| Key::string(format!("r-{index}")))
                .collect();
            if found != expected {
                return Err(fail(format!(
                    "{:?} selected {found:?}, expected {expected:?}",
                    query.filter
                )));
            }
        }
    }
    if capabilities.aggregate {
        aggregates(backend, &context, &object)?;
    }
    Ok(())
}

fn aggregates(
    backend: &dyn Backend,
    context: &ExecutionContext,
    object: &tesela_core::ApiName,
) -> Result<(), Error> {
    use AggregationFunction::{Avg, Count, Max, Min, Sum};
    let on = |function, property: Option<&str>, alias: &str| Aggregation {
        function,
        property: property.map(name),
        alias: alias.into(),
    };
    let query = |filter, group_by| AggregateQuery {
        filter,
        group_by,
        aggregations: vec![
            on(Count, None, "rows"),
            on(Count, Some("a"), "present"),
            on(Sum, Some("a"), "sum"),
            on(Avg, Some("a"), "avg"),
            on(Min, Some("a"), "min"),
            on(Max, Some("a"), "max"),
        ],
        ..AggregateQuery::default()
    };
    let int = Value::integer;
    let columns = ["rows", "present", "sum", "min", "max"];
    let cases = [
        (
            query(None, vec![]),
            vec![[int(6), int(4), int(EXACT + 3), int(-1), int(EXACT)]],
        ),
        (
            query(None, vec![name("b")]),
            vec![
                [int(3), int(1), int(-1), int(-1), int(-1)],
                [int(3), int(3), int(EXACT + 4), int(2), int(EXACT)],
            ],
        ),
        // No value at all: counts are zero, the rest is null.
        (
            query(Some(Filter::is_null(name("a"))), vec![]),
            vec![[int(2), int(0), Value::null(), Value::null(), Value::null()]],
        ),
    ];
    for (query, expected) in cases {
        let mut groups = backend.aggregate(context, object, &query)?.groups;
        groups.sort_by(|left, right| left.get("b").cmp(&right.get("b")));
        let found: Vec<_> = groups
            .iter()
            .map(|group| columns.map(|column| group.get(column).cloned().unwrap_or_default()))
            .collect();
        if found != expected {
            return Err(fail(format!(
                "aggregate by {:?} returned {found:?} for {columns:?}, expected {expected:?}",
                query.group_by
            )));
        }
    }
    let average = backend.aggregate(
        context,
        object,
        &query(Some(on_a(FilterOp::Lte, Some(2), &[])), vec![]),
    )?;
    if average.groups.first().and_then(|group| group.get("avg")) != Some(&int(1)) {
        return Err(fail("avg did not ignore missing values"));
    }
    Ok(())
}
