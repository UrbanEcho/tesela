//! Link type definitions.

use serde::{Deserialize, Serialize};
use tesela_core::{ApiName, Bits, Error, LinkCardinality, Value};

/// A named, directional relationship between two object types.
///
/// A link says *what* relates to *what*. When the relation can be read from the
/// records themselves, `matching` says which conditions make two records match,
/// in terms of properties and never of storage. When it cannot, because it is
/// kept in a junction table or behind a service, `matching` is empty and the
/// host binds a resolver. A bound resolver always answers for its link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkType {
    /// API name.
    pub api_name: ApiName,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// Source object type.
    pub from: ApiName,
    /// Target object type.
    pub to: ApiName,
    /// Conditions that must all hold for two records to be linked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matching: Vec<LinkCondition>,
    /// How many records each side reaches, when that is known.
    ///
    /// Absent means unknown, and an unknown side is treated as one that may
    /// repeat: a planner must not assume that following the link keeps the
    /// number of records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cardinality: Option<LinkCardinality>,
    /// The link that reads in the opposite direction, when one is declared.
    ///
    /// This is a semantic statement — "`owns` is the inverse of `owned_by`" —
    /// that lets a planner answer a reverse traversal without the caller
    /// having to know which direction was declared first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inverse: Option<ApiName>,
    /// When this link type was deprecated, as an ISO-8601 instant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated_at: Option<String>,
}

/// One condition of a link's matching rule.
///
/// `from` names a property of the source object type and `to` one of the
/// target. A missing value on either side never matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LinkCondition {
    /// Both values are equal.
    Equal {
        /// Source property.
        from: ApiName,
        /// Target property.
        to: ApiName,
    },
    /// The values differ by at most a tolerance, bounds included.
    Near {
        /// Source property.
        from: ApiName,
        /// Target property.
        to: ApiName,
        /// Largest accepted difference.
        tolerance: Tolerance,
    },
    /// The source geometry stands in a spatial relation to the target one.
    Spatial {
        /// Source geometry.
        from: ApiName,
        /// Target geometry.
        to: ApiName,
        /// Relation read from source to target.
        relation: SpatialRelation,
    },
}

/// Largest difference a [`LinkCondition::Near`] accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tolerance {
    /// Difference between two numbers, in their own unit.
    Number(Bits),
    /// Time between two dates or timestamps, in seconds.
    Seconds(Bits),
}

impl Tolerance {
    /// The size of the tolerance, in the unit its variant names.
    #[must_use]
    pub fn amount(self) -> f64 {
        match self {
            Self::Number(amount) | Self::Seconds(amount) => amount.get(),
        }
    }

    /// The inclusive range of numbers this close to `value`.
    ///
    /// Integers stay exact when the tolerance is whole. Spans of time are left
    /// to backends: values carry dates as text.
    pub fn around(self, value: &Value) -> Result<(Value, Value), Error> {
        const EXACT: f64 = 9_007_199_254_740_992.0;
        let Self::Number(tolerance) = self else {
            return Err(Error::unsupported(
                "a tolerance in seconds over JSON values",
            ));
        };
        let tolerance = tolerance.get();
        if let Some(center) = value.as_i64()
            && tolerance.fract() == 0.0
            && tolerance <= EXACT
        {
            let reach = tolerance as i64;
            return Ok((
                Value::integer(center.saturating_sub(reach)),
                Value::integer(center.saturating_add(reach)),
            ));
        }
        let center = value.as_f64().ok_or_else(|| {
            Error::validation(format!(
                "{value} is not a number to measure a tolerance from"
            ))
        })?;
        Ok((
            Value::float(center - tolerance),
            Value::float(center + tolerance),
        ))
    }
}

/// How the source geometry of a link relates to the target geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpatialRelation {
    /// The source contains the target.
    Contains,
    /// The source lies within the target.
    Within,
    /// The two share at least one point.
    Intersects,
    /// The two are at most this many meters apart.
    WithinMeters(Bits),
}

impl LinkCondition {
    /// Whether comparing values answers this condition, without date
    /// arithmetic or geometry.
    #[must_use]
    pub const fn is_filterable(&self) -> bool {
        matches!(
            self,
            Self::Equal { .. }
                | Self::Near {
                    tolerance: Tolerance::Number(_),
                    ..
                }
        )
    }

    /// The source property this condition reads.
    #[must_use]
    pub const fn from(&self) -> &ApiName {
        match self {
            Self::Equal { from, .. } | Self::Near { from, .. } | Self::Spatial { from, .. } => from,
        }
    }

    /// The target property this condition reads.
    #[must_use]
    pub const fn to(&self) -> &ApiName {
        match self {
            Self::Equal { to, .. } | Self::Near { to, .. } | Self::Spatial { to, .. } => to,
        }
    }

    /// The same condition read from target to source.
    #[must_use]
    pub fn reversed(&self) -> Self {
        let (from, to) = (self.to().clone(), self.from().clone());
        match self {
            Self::Equal { .. } => Self::Equal { from, to },
            Self::Near { tolerance, .. } => Self::Near {
                from,
                to,
                tolerance: *tolerance,
            },
            Self::Spatial { relation, .. } => Self::Spatial {
                from,
                to,
                relation: match relation {
                    SpatialRelation::Contains => SpatialRelation::Within,
                    SpatialRelation::Within => SpatialRelation::Contains,
                    symmetric => *symmetric,
                },
            },
        }
    }
}
