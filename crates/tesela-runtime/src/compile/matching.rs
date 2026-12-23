//! Validation of the matching rules links declare.

use tesela_ir::{LinkCondition, SpatialRelation, Tolerance};

use super::*;

/// Explain why a condition cannot relate the two object types, if it cannot.
pub(super) fn condition_problem(
    condition: &LinkCondition,
    from: &CompiledObjectType,
    to: &CompiledObjectType,
) -> Option<String> {
    let (left, right) = match (from.property(condition.from()), to.property(condition.to())) {
        (Some(left), Some(right)) => (left.data_type(), right.data_type()),
        (None, _) => {
            return Some(format!(
                "reads '{}', which is not a property of '{from}'",
                condition.from()
            ));
        }
        (_, None) => {
            return Some(format!(
                "reads '{}', which is not a property of '{to}'",
                condition.to()
            ));
        }
    };
    let is_distance = |amount: f64| amount.is_finite() && amount >= 0.0;
    let described = match condition {
        LinkCondition::Equal { .. } if !comparable(left, right) => "compares for equality",
        LinkCondition::Near { tolerance, .. } => {
            if !is_distance(tolerance.amount()) {
                return Some("has a tolerance that is not a positive number or zero".into());
            }
            let supports = |data_type: DataType| match tolerance {
                Tolerance::Number(_) => data_type.is_numeric(),
                Tolerance::Seconds(_) => data_type.is_temporal(),
            };
            if supports(left) && supports(right) {
                return None;
            }
            "measures the difference between"
        }
        LinkCondition::Spatial { relation, .. } => {
            if let SpatialRelation::WithinMeters(meters) = relation
                && !is_distance(meters.get())
            {
                return Some("has a distance that is not a positive number or zero".into());
            }
            if left == DataType::Geometry && right == DataType::Geometry {
                return None;
            }
            "relates in space"
        }
        LinkCondition::Equal { .. } => return None,
    };
    Some(format!(
        "{described} '{}' ({left:?}) and '{}' ({right:?}), which does not apply to those types",
        condition.from(),
        condition.to()
    ))
}

/// Whether two declared types carry values that can be equal.
fn comparable(left: DataType, right: DataType) -> bool {
    let is_text = |data_type| {
        matches!(
            data_type,
            DataType::String | DataType::Uuid | DataType::Enum
        )
    };
    left.is_ordered()
        && (left == right
            || (left.is_numeric() && right.is_numeric())
            || (is_text(left) && is_text(right)))
}

/// Whether equality on `properties` alone selects at most one record.
pub(super) fn covers_identity<'a>(
    object: &CompiledObjectType,
    properties: impl Iterator<Item = &'a ApiName> + Clone,
) -> bool {
    !object.primary_key().is_empty()
        && object
            .primary_key()
            .iter()
            .all(|key| properties.clone().any(|property| property == key))
}

/// Whether two rules state the same conditions, in any order.
pub(super) fn same_conditions(left: &[LinkCondition], right: &[LinkCondition]) -> bool {
    left.len() == right.len()
        && left.iter().all(|condition| right.contains(condition))
        && right.iter().all(|condition| left.contains(condition))
}
