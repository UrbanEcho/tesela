//! Residual filters compiled against a resolved field layout.

use tesela_core::{Error, FilterOp, KeySet, LikePlan, Value, truth};
use tesela_ir::Filter;

use super::access::RowAccess;

/// A filter whose fields are resolved to slots and whose operands are
/// borrowed from the query.
pub(crate) enum Predicate<'q, S> {
    And(Vec<Self>),
    Or(Vec<Self>),
    Not(Box<Self>),
    Leaf(Box<Leaf<'q, S>>),
}

pub(crate) struct Leaf<'q, S> {
    op: FilterOp,
    slot: Option<S>,
    value: Option<&'q Value>,
    bounds: Option<(&'q Value, &'q Value)>,
    membership: KeySet,
    like: Option<LikePlan>,
}

impl<'q, S: Clone> Predicate<'q, S> {
    pub(crate) fn compile<A: RowAccess<Slot = S>>(
        access: &A,
        filter: &'q Filter,
    ) -> Result<Self, Error> {
        let children = |args: &'q [Filter]| {
            args.iter()
                .map(|item| Self::compile(access, item))
                .collect::<Result<Vec<_>, _>>()
        };
        match filter.op {
            FilterOp::And => Ok(Self::And(children(&filter.args)?)),
            FilterOp::Or => Ok(Self::Or(children(&filter.args)?)),
            FilterOp::Not => Ok(Self::Not(Box::new(
                filter
                    .args
                    .first()
                    .map(|item| Self::compile(access, item))
                    .transpose()?
                    .unwrap_or(Self::And(Vec::new())),
            ))),
            op => Ok(Self::Leaf(Box::new(Leaf::compile(access, op, filter)?))),
        }
    }

    /// Whether the predicate selects the row.
    pub(crate) fn matches<A: RowAccess<Slot = S>>(&self, access: &A, row: &A::Row) -> bool {
        self.evaluate(access, row) == Some(true)
    }

    /// Three-valued evaluation, equal to what a SQL engine decides natively.
    fn evaluate<A: RowAccess<Slot = S>>(&self, access: &A, row: &A::Row) -> Option<bool> {
        match self {
            Self::And(items) => truth::all(items.iter().map(|item| item.evaluate(access, row))),
            Self::Or(items) => truth::any(items.iter().map(|item| item.evaluate(access, row))),
            Self::Not(item) => item.evaluate(access, row).map(|value| !value),
            Self::Leaf(leaf) => {
                leaf.evaluate(leaf.slot.as_ref().and_then(|slot| access.value(row, slot)))
            }
        }
    }
}

impl<'q, S: Clone> Leaf<'q, S> {
    fn compile<A: RowAccess<Slot = S>>(
        access: &A,
        op: FilterOp,
        filter: &'q Filter,
    ) -> Result<Self, Error> {
        let membership = if matches!(op, FilterOp::In | FilterOp::NotIn) {
            filter.values.iter().map(tesela_core::Key::from).collect()
        } else {
            KeySet::default()
        };
        let like = (op == FilterOp::Like)
            .then(|| {
                filter
                    .value
                    .as_ref()
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::bad_request("LIKE requires a string pattern"))
                    .and_then(|pattern| {
                        LikePlan::new(pattern)
                            .map_err(|error| Error::bad_request(error.to_string()))
                    })
            })
            .transpose()?;
        Ok(Self {
            op,
            slot: filter.field.as_ref().map(|field| access.slot(field)),
            value: filter.value.as_ref(),
            bounds: filter.values.first().zip(filter.values.get(1)),
            membership,
            like,
        })
    }

    /// `None` when the stored value or the operand is missing.
    fn evaluate(&self, actual: Option<&Value>) -> Option<bool> {
        let actual = actual.filter(|value| !value.is_null());
        match self.op {
            FilterOp::IsNull => return Some(actual.is_none()),
            FilterOp::IsNotNull => return Some(actual.is_some()),
            _ => {}
        }
        let actual = actual?;
        let expected = || self.value.filter(|value| !value.is_null());
        let compare = |test: fn(&Value, &Value) -> bool| expected().map(|item| test(actual, item));
        let text = |test: fn(&str, &str) -> bool| {
            let expected = expected()?.as_str()?;
            Some(actual.as_str().is_some_and(|actual| test(actual, expected)))
        };
        match self.op {
            FilterOp::Eq => compare(|left, right| left == right),
            FilterOp::Ne => compare(|left, right| left != right),
            FilterOp::Lt => compare(|left, right| left < right),
            FilterOp::Lte => compare(|left, right| left <= right),
            FilterOp::Gt => compare(|left, right| left > right),
            FilterOp::Gte => compare(|left, right| left >= right),
            FilterOp::In => Some(self.membership.contains_value(actual)),
            FilterOp::NotIn => Some(!self.membership.contains_value(actual)),
            FilterOp::Between => self
                .bounds
                .map(|(low, high)| actual >= low && actual <= high),
            FilterOp::Contains => text(|actual, expected| actual.contains(expected)),
            FilterOp::StartsWith => text(|actual, expected| actual.starts_with(expected)),
            FilterOp::EndsWith => text(|actual, expected| actual.ends_with(expected)),
            FilterOp::Like => self
                .like
                .as_ref()
                .map(|plan| actual.as_str().is_some_and(|text| plan.matches(text))),
            FilterOp::And
            | FilterOp::Or
            | FilterOp::Not
            | FilterOp::IsNull
            | FilterOp::IsNotNull => None,
        }
    }
}
