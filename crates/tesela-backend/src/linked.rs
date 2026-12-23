//! Aggregation of one object type by what its records are linked to.
//!
//! A join repeats a record for every match, so a total taken after it is
//! inflated without any error. Here the measured records stay whole: each one
//! is reduced to the distinct groups its links reach, and is added once to each
//! of those groups. The answer is right whether or not a link repeats, and says
//! when groups overlap and therefore do not add up to the whole.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use tesela_core::{ApiName, Error, Key, Value};
use tesela_ir::{AggregateResult, Filter, LinkCondition, Record};

use crate::aggregate::{State, group_row};
use crate::{Aggregation, LinkedKey};

/// One link an aggregate follows, resolved and carrying the caller's policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedLink {
    /// Link API name.
    pub link: ApiName,
    /// Position in [`LinkedAggregate::links`] of the link this one continues,
    /// always an earlier one; `None` starts at the measured object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    /// Object type the link reaches.
    pub object: ApiName,
    /// Conditions that must all hold, read from the parent to `object`.
    pub matching: Vec<LinkCondition>,
    /// Whether a parent record reaches at most one record.
    pub target_is_unique: bool,
    /// Records of `object` that exist for this caller and question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<Filter>,
    /// Whether a measured record that reaches nothing here is left out.
    /// Otherwise it stays, grouped under null.
    pub required: bool,
    /// Properties of `object` to group by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_by: Vec<LinkedKey>,
}

/// An aggregation across links, validated and ready for any engine.
///
/// Every filter already includes the caller's policy, so an engine that
/// executes the plan as written cannot reveal more than the caller may see. A
/// measured record counts once in each distinct group it reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedAggregate {
    /// The measured object type.
    pub object: ApiName,
    /// Filter over the measured records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<Filter>,
    /// Properties of the measured object to group by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_by: Vec<ApiName>,
    /// Figures over properties of the measured object.
    pub aggregations: Vec<Aggregation>,
    /// Links to follow, each after the one it continues.
    pub links: Vec<PlannedLink>,
}

impl LinkedAggregate {
    /// The object types read besides the measured one, in link order.
    pub fn linked_objects(&self) -> impl Iterator<Item = &ApiName> {
        self.links.iter().map(|link| &link.object)
    }

    /// Output columns that hold group keys, in the order groups are sorted by.
    #[must_use]
    pub fn group_columns(&self) -> Vec<ApiName> {
        let mut columns = self.group_by.clone();
        self.each_child(None, &mut |link| {
            columns.extend(link.group_by.iter().map(|key| key.alias.clone()));
        });
        columns
    }

    fn each_child(&self, parent: Option<usize>, visit: &mut dyn FnMut(&PlannedLink)) {
        for (index, link) in self.links.iter().enumerate() {
            if link.parent == parent {
                visit(link);
                self.each_child(Some(index), visit);
            }
        }
    }
}

/// Records of one linked object, indexed by the values its rule equates.
#[derive(Default)]
struct Linked {
    /// Sorted by the first property the rule matches within a tolerance.
    buckets: HashMap<Vec<Key>, Vec<Record>>,
    children: Vec<usize>,
    width: usize,
}

/// Executes a [`LinkedAggregate`] over rows the host feeds it.
///
/// Linked records are held in memory and measured records are not, so memory
/// follows the linked side. Feed every linked object with
/// [`add_linked`](Self::add_linked), then the measured records.
pub struct LinkedAccumulator<'p> {
    plan: &'p LinkedAggregate,
    linked: Vec<Linked>,
    roots: Vec<usize>,
    groups: HashMap<Vec<Key>, Vec<State>>,
    overlapping: bool,
    sealed: bool,
}

type Tuples = BTreeSet<Vec<Key>>;

impl<'p> LinkedAccumulator<'p> {
    /// Prepare the plan, refusing rules only a specialised engine can answer.
    pub fn new(plan: &'p LinkedAggregate) -> Result<Self, Error> {
        let mut linked: Vec<Linked> = Vec::with_capacity(plan.links.len());
        let mut roots = Vec::new();
        for (index, link) in plan.links.iter().enumerate() {
            if let Some(condition) = link.matching.iter().find(|item| !item.is_filterable()) {
                return Err(Error::unsupported(format!(
                    "link '{}' matches '{}' and '{}' in time or space, which needs a backend \
                     that aggregates across links itself",
                    link.link,
                    condition.from(),
                    condition.to()
                )));
            }
            if link.matching.is_empty() {
                return Err(Error::unsupported(format!(
                    "link '{}' states no matching rule, so it cannot be followed for every record",
                    link.link
                )));
            }
            match link.parent {
                None => roots.push(index),
                Some(parent) => linked
                    .get_mut(parent)
                    .ok_or_else(|| Error::internal("a link precedes the one it continues"))?
                    .children
                    .push(index),
            }
            linked.push(Linked::default());
        }
        for index in (0..linked.len()).rev() {
            let below: usize = linked[index]
                .children
                .iter()
                .map(|child| linked[*child].width)
                .sum();
            linked[index].width = plan.links[index].group_by.len() + below;
        }
        Ok(Self {
            plan,
            linked,
            roots,
            groups: HashMap::new(),
            overlapping: false,
            sealed: false,
        })
    }

    /// Hold the records of the link at `index`, already filtered.
    pub fn add_linked(&mut self, index: usize, records: Vec<Record>) {
        let link = &self.plan.links[index];
        let near = first_near(&link.matching);
        for record in records {
            let Some(key) = equal_key(&link.matching, &record, LinkCondition::to) else {
                continue;
            };
            if near.is_some_and(|condition| present(&record, condition.to()).is_none()) {
                continue;
            }
            self.linked[index]
                .buckets
                .entry(key)
                .or_default()
                .push(record);
        }
    }

    /// Sort what tolerances search, once every linked record is held.
    fn seal(&mut self) {
        if std::mem::replace(&mut self.sealed, true) {
            return;
        }
        for (linked, link) in self.linked.iter_mut().zip(&self.plan.links) {
            let Some(condition) = first_near(&link.matching) else {
                continue;
            };
            for bucket in linked.buckets.values_mut() {
                bucket.sort_by(|left, right| {
                    present(left, condition.to()).cmp(&present(right, condition.to()))
                });
            }
        }
    }

    /// Add measured records, already filtered.
    pub fn add(&mut self, records: &[Record]) -> Result<(), Error> {
        self.seal();
        for record in records {
            let own: Vec<Key> = keys_of(record, self.plan.group_by.iter());
            let Some(tuples) = self.expand(own, &self.roots, record)? else {
                continue;
            };
            self.overlapping |= tuples.len() > 1;
            for tuple in tuples {
                let states = self
                    .groups
                    .entry(tuple)
                    .or_insert_with(|| self.plan.aggregations.iter().map(State::new).collect());
                for (state, aggregation) in states.iter_mut().zip(&self.plan.aggregations) {
                    state.add(
                        aggregation
                            .property
                            .as_ref()
                            .and_then(|name| record.values.get(name)),
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Finish, ordering groups by their key.
    pub fn finish(mut self) -> Result<AggregateResult, Error> {
        let columns = self.plan.group_columns();
        if self.groups.is_empty() && columns.is_empty() {
            let states = self.plan.aggregations.iter().map(State::new).collect();
            self.groups.insert(Vec::new(), states);
        }
        let mut groups: Vec<_> = self.groups.into_iter().collect();
        groups.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(AggregateResult {
            groups: groups
                .into_iter()
                .map(|(key, states)| group_row(&columns, key, &self.plan.aggregations, states))
                .collect::<Result<_, _>>()?,
            overlapping: self.overlapping,
        })
    }

    /// The distinct group keys `record` reaches through `links`, each starting
    /// with `own`. `None` when a required link reaches nothing.
    fn expand(
        &self,
        own: Vec<Key>,
        links: &[usize],
        record: &Record,
    ) -> Result<Option<Tuples>, Error> {
        let mut tuples = Tuples::from([own]);
        for index in links {
            let mut reached = Tuples::new();
            for target in self.matches(*index, record)? {
                let own = keys_of(
                    target,
                    self.plan.links[*index]
                        .group_by
                        .iter()
                        .map(|key| &key.property),
                );
                let below = self.expand(own, &self.linked[*index].children, target)?;
                reached.extend(below.into_iter().flatten());
                if self.linked[*index].width == 0 && !reached.is_empty() {
                    break;
                }
            }
            if reached.is_empty() {
                if self.plan.links[*index].required {
                    return Ok(None);
                }
                reached.insert(vec![Key::Null; self.linked[*index].width]);
            }
            tuples = tuples
                .iter()
                .flat_map(|left| {
                    reached
                        .iter()
                        .map(move |right| left.iter().chain(right).cloned().collect())
                })
                .collect();
        }
        Ok(Some(tuples))
    }

    /// Held records the link at `index` matches with `source`.
    fn matches<'a>(&'a self, index: usize, source: &'a Record) -> Result<Vec<&'a Record>, Error> {
        let rule = &self.plan.links[index].matching;
        let Some(bucket) = equal_key(rule, source, LinkCondition::from)
            .and_then(|key| self.linked[index].buckets.get(&key))
        else {
            return Ok(Vec::new());
        };
        let mut ranges = Vec::new();
        for condition in rule {
            if let LinkCondition::Near { tolerance, .. } = condition {
                let Some(value) = present(source, condition.from()) else {
                    return Ok(Vec::new());
                };
                ranges.push((condition.to(), tolerance.around(value)?));
            }
        }
        let Some((first, (low, high))) = ranges.first() else {
            return Ok(bucket.iter().collect());
        };
        let from = bucket.partition_point(|row| present(row, first) < Some(low));
        Ok(bucket[from..]
            .iter()
            .take_while(|row| present(row, first) <= Some(high))
            .filter(|row| {
                ranges[1..].iter().all(|(property, (low, high))| {
                    present(row, property).is_some_and(|value| value >= low && value <= high)
                })
            })
            .collect())
    }
}

fn first_near(rule: &[LinkCondition]) -> Option<&LinkCondition> {
    rule.iter()
        .find(|condition| matches!(condition, LinkCondition::Near { .. }))
}

fn present<'r>(record: &'r Record, property: &ApiName) -> Option<&'r Value> {
    record.values.get(property).filter(|value| !value.is_null())
}

/// The values a rule equates on one side; `None` when any is missing.
fn equal_key(
    rule: &[LinkCondition],
    record: &Record,
    side: fn(&LinkCondition) -> &ApiName,
) -> Option<Vec<Key>> {
    rule.iter()
        .filter(|condition| matches!(condition, LinkCondition::Equal { .. }))
        .map(|condition| present(record, side(condition)).map(Key::from))
        .collect()
}

fn keys_of<'a>(record: &Record, properties: impl Iterator<Item = &'a ApiName>) -> Vec<Key> {
    properties
        .map(|property| record.values.get(property).map_or(Key::Null, Key::from))
        .collect()
}
