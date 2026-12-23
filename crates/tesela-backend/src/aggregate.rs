//! One-pass grouped aggregation shared by every residual path.
//!
//! Groups are found by hashing the grouped values in place, so a row that
//! joins an existing group allocates nothing. Only the group state and the
//! running extrema are retained, never the rows.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use tesela_core::{ApiName, Error, Key, Value, hash_values};
use tesela_ir::{AggregateResult, Record};

use crate::residual::RowAccess;
use crate::{AggregateQuery, Aggregation, AggregationFunction};

const NONE: u32 = u32::MAX;

/// Running state of one aggregation, holding only what its function needs.
///
/// Missing values are ignored, as every SQL engine does: they are not counted,
/// they never win an extremum, and an aggregate that saw no value is `null`.
#[derive(Clone)]
pub(crate) enum State {
    /// Every row.
    Rows(u64),
    /// Rows where the property is present.
    Present(u64),
    /// Integers add exactly; floats only join at the end.
    Total(Total),
    Average(Total),
    /// The extremum kept when a candidate compares as the ordering.
    Extremum(Ordering, Option<Value>),
}

#[derive(Default, Clone)]
pub(crate) struct Total {
    count: u64,
    integers: i128,
    floats: Option<f64>,
}

impl Total {
    fn add(&mut self, value: &Value) -> Result<(), Error> {
        if let Some(integer) = value.as_i64() {
            self.integers += i128::from(integer);
        } else if let Some(integer) = value.0.as_u64() {
            self.integers += i128::from(integer);
        } else if let Some(float) = value.as_f64() {
            *self.floats.get_or_insert(0.0) += float;
        } else {
            return Err(Error::unsupported(
                "sum and avg need JSON numbers; aggregate decimal text in a backend that does it natively",
            ));
        }
        self.count += 1;
        Ok(())
    }

    fn sum(&self) -> Result<Value, Error> {
        if self.count == 0 {
            return Ok(Value::null());
        }
        if let Some(floats) = self.floats {
            return finite(self.integers as f64 + floats);
        }
        i64::try_from(self.integers)
            .map(Value::integer)
            .or_else(|_| {
                u64::try_from(self.integers).map(|sum| Value::new(serde_json::Value::from(sum)))
            })
            .map_err(|_| Error::validation("sum exceeds the 64-bit integer range"))
    }

    fn average(&self) -> Result<Value, Error> {
        if self.count == 0 {
            return Ok(Value::null());
        }
        finite((self.integers as f64 + self.floats.unwrap_or(0.0)) / self.count as f64)
    }
}

/// JSON has no infinity, so an overflowing float would silently become `null`.
fn finite(value: f64) -> Result<Value, Error> {
    if value.is_finite() {
        Ok(Value::float(value))
    } else {
        Err(Error::validation("aggregate exceeds the float range"))
    }
}

impl State {
    pub(crate) fn new(aggregation: &Aggregation) -> Self {
        match aggregation.function {
            AggregationFunction::Count if aggregation.property.is_none() => Self::Rows(0),
            AggregationFunction::Count => Self::Present(0),
            AggregationFunction::Sum => Self::Total(Total::default()),
            AggregationFunction::Avg => Self::Average(Total::default()),
            AggregationFunction::Min => Self::Extremum(Ordering::Less, None),
            AggregationFunction::Max => Self::Extremum(Ordering::Greater, None),
        }
    }

    pub(crate) fn add(&mut self, value: Option<&Value>) -> Result<(), Error> {
        if let Self::Rows(count) = self {
            *count += 1;
            return Ok(());
        }
        let Some(value) = value.filter(|value| !value.is_null()) else {
            return Ok(());
        };
        match self {
            Self::Rows(count) | Self::Present(count) => *count += 1,
            Self::Total(total) | Self::Average(total) => total.add(value)?,
            Self::Extremum(wanted, best) => {
                if best.as_ref().is_none_or(|best| value.cmp(best) == *wanted) {
                    *best = Some(value.clone());
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Value, Error> {
        match self {
            Self::Rows(count) | Self::Present(count) => i64::try_from(count)
                .map(Value::integer)
                .map_err(|_| Error::validation("count exceeds the 64-bit integer range")),
            Self::Total(total) => total.sum(),
            Self::Average(total) => total.average(),
            Self::Extremum(_, best) => Ok(best.unwrap_or_default()),
        }
    }
}

/// One output row: the group key by column name, then each figure by alias.
pub(crate) fn group_row(
    columns: &[ApiName],
    key: Vec<Key>,
    aggregations: &[Aggregation],
    states: Vec<State>,
) -> Result<BTreeMap<String, Value>, Error> {
    let mut row = BTreeMap::new();
    for (column, part) in columns.iter().zip(key) {
        row.insert(column.to_string(), part.to_value());
    }
    for (aggregation, state) in aggregations.iter().zip(states) {
        row.insert(aggregation.alias.clone(), state.finish()?);
    }
    Ok(row)
}

struct Group {
    key: Vec<Key>,
    states: Vec<State>,
    next: u32,
}

/// Grouped aggregation over rows read through a resolved field layout.
pub(crate) struct Aggregator<'q, S> {
    fields: Vec<ApiName>,
    group_slots: Vec<S>,
    aggregations: &'q [Aggregation],
    value_slots: Vec<Option<S>>,
    groups: Vec<Group>,
    heads: HashMap<u64, u32>,
}

impl<'q, S: Clone> Aggregator<'q, S> {
    pub(crate) fn new<A: RowAccess<Slot = S>>(
        access: &A,
        fields: Vec<ApiName>,
        aggregations: &'q [Aggregation],
    ) -> Self {
        Self {
            group_slots: fields.iter().map(|field| access.slot(field)).collect(),
            value_slots: aggregations
                .iter()
                .map(|item| item.property.as_ref().map(|field| access.slot(field)))
                .collect(),
            fields,
            aggregations,
            groups: Vec::new(),
            heads: HashMap::new(),
        }
    }

    pub(crate) fn add<A: RowAccess<Slot = S>>(
        &mut self,
        access: &A,
        row: &A::Row,
    ) -> Result<(), Error> {
        let hash = hash_values(self.group_slots.iter().map(|slot| access.value(row, slot)));
        let index = self.group_of(access, row, hash);
        let group = &mut self.groups[index];
        for (state, slot) in group.states.iter_mut().zip(&self.value_slots) {
            state.add(slot.as_ref().and_then(|slot| access.value(row, slot)))?;
        }
        Ok(())
    }

    fn group_of<A: RowAccess<Slot = S>>(&mut self, access: &A, row: &A::Row, hash: u64) -> usize {
        let mut cursor = self.heads.get(&hash).copied().unwrap_or(NONE);
        while cursor != NONE {
            let group = &self.groups[cursor as usize];
            let same = group.key.iter().zip(&self.group_slots).all(|(key, slot)| {
                match access.value(row, slot) {
                    Some(value) => key.eq_value(value),
                    None => key.is_null(),
                }
            });
            if same {
                return cursor as usize;
            }
            cursor = group.next;
        }
        let index = self.groups.len();
        let key = self
            .group_slots
            .iter()
            .map(|slot| access.value(row, slot).map_or(Key::Null, Key::from))
            .collect();
        let next = self.heads.insert(hash, index as u32).unwrap_or(NONE);
        self.groups.push(Group {
            key,
            states: self.aggregations.iter().map(State::new).collect(),
            next,
        });
        index
    }

    pub(crate) fn finish(mut self) -> Result<AggregateResult, Error> {
        if self.groups.is_empty() && self.fields.is_empty() {
            self.groups.push(Group {
                key: Vec::new(),
                states: self.aggregations.iter().map(State::new).collect(),
                next: NONE,
            });
        }
        self.groups.sort_by(|left, right| left.key.cmp(&right.key));
        let groups = self
            .groups
            .into_iter()
            .map(|group| group_row(&self.fields, group.key, self.aggregations, group.states))
            .collect::<Result<_, Error>>()?;
        Ok(AggregateResult {
            groups,
            overlapping: false,
        })
    }
}

/// Streaming grouped aggregation over [`Record`]s.
///
/// Hosts without native aggregation feed pages through [`extend`] and read the
/// groups once at the end; the accumulator keeps group state, not rows.
///
/// [`extend`]: AggregateAccumulator::extend
pub struct AggregateAccumulator<'q>(Aggregator<'q, ApiName>);

impl<'q> AggregateAccumulator<'q> {
    /// Start an aggregation.
    #[must_use]
    pub fn new(query: &'q AggregateQuery) -> Self {
        Self(Aggregator::new(
            &crate::residual::Borrowed::default(),
            query.group_by.clone(),
            &query.aggregations,
        ))
    }

    /// Fold one batch of records into the groups.
    ///
    /// Fails when `sum` or `avg` meets a value that is not a number.
    pub fn extend(&mut self, records: &[Record]) -> Result<(), Error> {
        let access = crate::residual::Borrowed::default();
        for record in records {
            self.0.add(&access, &record)?;
        }
        Ok(())
    }

    /// Finish the aggregation, ordering groups by their key.
    ///
    /// Fails instead of rounding or wrapping when a result does not fit.
    pub fn finish(self) -> Result<AggregateResult, Error> {
        self.0.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: i64, region: Option<&str>, total: Option<i64>) -> Record {
        let mut values = BTreeMap::new();
        if let Some(region) = region {
            values.insert(ApiName::new_unchecked("region"), Value::string(region));
        }
        if let Some(total) = total {
            values.insert(ApiName::new_unchecked("total"), Value::integer(total));
        }
        Record::new(Key::I64(id), values)
    }

    fn query(group_by: &[&str]) -> AggregateQuery {
        AggregateQuery {
            filter: None,
            group_by: group_by.iter().map(ApiName::new_unchecked).collect(),
            aggregations: vec![
                Aggregation {
                    function: AggregationFunction::Count,
                    property: None,
                    alias: "n".into(),
                },
                Aggregation {
                    function: AggregationFunction::Sum,
                    property: Some(ApiName::new_unchecked("total")),
                    alias: "sum".into(),
                },
                Aggregation {
                    function: AggregationFunction::Max,
                    property: Some(ApiName::new_unchecked("total")),
                    alias: "max".into(),
                },
            ],
            ..AggregateQuery::default()
        }
    }

    #[test]
    fn groups_are_ordered_and_missing_fields_group_as_null() {
        let query = query(&["region"]);
        let mut accumulator = AggregateAccumulator::new(&query);
        accumulator
            .extend(&[
                record(1, Some("south"), Some(5)),
                record(2, None, Some(1)),
                record(3, Some("north"), None),
                record(4, Some("south"), Some(7)),
            ])
            .unwrap();
        let groups = accumulator.finish().unwrap().groups;
        let regions: Vec<_> = groups.iter().map(|group| group["region"].clone()).collect();
        assert_eq!(
            regions,
            [
                Value::null(),
                Value::string("north"),
                Value::string("south")
            ]
        );
        assert_eq!(groups[2]["n"], Value::integer(2));
        assert_eq!(groups[2]["sum"], Value::float(12.0));
        assert_eq!(groups[2]["max"], Value::integer(7));
        assert_eq!(groups[1]["max"], Value::null());
    }

    #[test]
    fn an_empty_ungrouped_aggregation_still_yields_one_row() {
        let query = query(&[]);
        let groups = AggregateAccumulator::new(&query).finish().unwrap().groups;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["n"], Value::integer(0));
        let query = self::query(&["region"]);
        assert!(
            AggregateAccumulator::new(&query)
                .finish()
                .unwrap()
                .groups
                .is_empty()
        );
    }

    fn aggregate(values: &[Value], function: AggregationFunction) -> Result<Value, Error> {
        let query = AggregateQuery {
            aggregations: vec![Aggregation {
                function,
                property: Some(ApiName::new_unchecked("x")),
                alias: "out".into(),
            }],
            ..AggregateQuery::default()
        };
        let mut accumulator = AggregateAccumulator::new(&query);
        for (id, value) in values.iter().enumerate() {
            let values = BTreeMap::from([(ApiName::new_unchecked("x"), value.clone())]);
            accumulator.extend(&[Record::new(Key::I64(id as i64), values)])?;
        }
        Ok(accumulator.finish()?.groups.remove(0)["out"].clone())
    }

    #[test]
    fn missing_values_are_ignored_by_every_function() {
        use AggregationFunction::{Avg, Count, Max, Min, Sum};
        let values = [
            Value::null(),
            Value::integer(5),
            Value::float(-1.0),
            Value::null(),
        ];
        assert_eq!(aggregate(&values, Count).unwrap(), Value::integer(2));
        assert_eq!(aggregate(&values, Sum).unwrap(), Value::integer(4));
        assert_eq!(aggregate(&values, Avg).unwrap(), Value::integer(2));
        assert_eq!(aggregate(&values, Min).unwrap(), Value::integer(-1));
        assert_eq!(aggregate(&values, Max).unwrap(), Value::integer(5));
        for function in [Sum, Avg, Min, Max] {
            assert!(aggregate(&[Value::null()], function).unwrap().is_null());
        }
        assert_eq!(
            aggregate(&[Value::null()], Count).unwrap(),
            Value::integer(0)
        );
    }

    #[test]
    fn integer_sums_are_exact_or_an_error() {
        let sum = |values: &[Value]| aggregate(values, AggregationFunction::Sum);
        let large = Value::integer(9_007_199_254_740_993);
        assert_eq!(sum(std::slice::from_ref(&large)).unwrap(), large);
        let most = Value::integer(i64::MAX);
        let unsigned = Value::new(serde_json::Value::from(i64::MAX as u64 * 2));
        assert_eq!(sum(&[most.clone(), most.clone()]).unwrap(), unsigned);
        assert!(sum(&[most.clone(), most.clone(), most]).is_err());
        assert!(sum(&[Value::float(f64::MAX), Value::float(f64::MAX)]).is_err());
        assert!(sum(&[Value::string("12.5")]).is_err());
    }
}
