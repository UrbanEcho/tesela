//! Typed aggregation plans, optionally across links.

use std::marker::PhantomData;

use super::{Plan, sealed};
use crate::error::Error;
use crate::model::{AggregationResult, Execution, Field, Link, Object};
use crate::query::{AggregateExpr, Expr};
use crate::raw::{self, ApiName};

/// Aggregation plan.
#[derive(Debug, Clone)]
pub struct Aggregate<T: Object> {
    pub(super) raw: raw::AggregateQuery,
    pub(super) marker: PhantomData<fn() -> T>,
}
impl<T: Object> Aggregate<T> {
    /// Add another group key.
    #[must_use]
    pub fn group_by<U>(mut self, field: Field<T, U>) -> Self {
        self.raw.group_by.push(field.name());
        self
    }
    /// Add aggregate outputs.
    #[must_use]
    pub fn agg(mut self, expressions: impl IntoIterator<Item = AggregateExpr<T>>) -> Self {
        self.raw
            .aggregations
            .extend(expressions.into_iter().map(|item| item.aggregation));
        self
    }
}
impl<T: Object> Aggregate<T> {
    /// Filter or group by the records a path of links reaches.
    ///
    /// Each value of `T` counts once per group, whatever a link repeats.
    #[must_use]
    pub fn linked<U: Object>(mut self, scope: Linked<T, U>) -> Self {
        self.raw.links.push(scope.scope);
        self
    }
}

/// A path of links from `T` to `U`.
#[derive(Debug, Clone)]
pub struct Path<T, U> {
    links: Vec<ApiName>,
    marker: PhantomData<fn() -> (T, U)>,
}

/// Start a path of links.
#[must_use]
pub fn through<L: Link>() -> Path<L::Source, L::Target> {
    Path {
        links: vec![L::definition().api_name],
        marker: PhantomData,
    }
}

impl<T: Object, U: Object> Path<T, U> {
    /// Follow another link from where the path ends.
    #[must_use]
    pub fn then<L: Link<Source = U>>(mut self) -> Path<T, L::Target> {
        self.links.push(L::definition().api_name);
        Path {
            links: self.links,
            marker: PhantomData,
        }
    }
    /// Keep only the linked records that match, and the values that reach one.
    #[must_use]
    pub fn filter(self, predicate: Expr<U>) -> Linked<T, U> {
        let mut linked = self.end();
        linked.scope.filter = Some(predicate.filter);
        linked
    }
    /// Group by a field of the linked object, under an output name.
    #[must_use]
    pub fn group_by<V>(self, field: Field<U, V>, alias: &'static str) -> Linked<T, U> {
        self.end().group_by(field, alias)
    }
    fn end(self) -> Linked<T, U> {
        Linked {
            scope: raw::LinkedScope {
                through: self.links,
                ..Default::default()
            },
            marker: PhantomData,
        }
    }
}

/// What an aggregate asks about the records a [`Path`] reaches.
#[derive(Debug, Clone)]
pub struct Linked<T, U> {
    scope: raw::LinkedScope,
    marker: PhantomData<fn() -> (T, U)>,
}

impl<T: Object, U: Object> Linked<T, U> {
    /// Group by a field of the linked object, under an output name.
    #[must_use]
    pub fn group_by<V>(mut self, field: Field<U, V>, alias: &'static str) -> Self {
        self.scope.group_by.push(raw::LinkedKey {
            property: field.name(),
            alias: ApiName::new_unchecked(alias),
        });
        self
    }
}

impl<T: Object> sealed::Sealed for Aggregate<T> {}
impl<T: Object> Plan for Aggregate<T> {
    type Output = AggregationResult;
    fn execute(
        self,
        runtime: &raw::Runtime,
        context: &crate::Context,
    ) -> Result<Execution<Self::Output>, Error> {
        let execution = runtime.aggregate(context, &T::api_name(), self.raw)?;
        Ok(Execution {
            value: AggregationResult {
                groups: execution.output.groups,
                overlapping: execution.output.overlapping,
            },
            receipt: execution.receipt,
            revision: None,
        })
    }
}
