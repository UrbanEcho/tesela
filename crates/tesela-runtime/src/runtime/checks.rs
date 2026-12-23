//! Validation of what a caller names, against the ontology and the policy.

use super::*;

/// Validate everything a caller names in a query, before policy filters join it.
pub(super) fn check_query(
    object: &CompiledObjectType,
    query: &Query,
    redactions: &[ApiName],
) -> Result<(), Error> {
    check_cursor(object, query.cursor.as_ref())?;
    check_filter(object, query.filter.as_ref(), redactions)?;
    check_sort(object, &query.sort, redactions)?;
    check_fields(object, query.fields.as_deref())
}

/// Reject a caller expression over a property the caller may not read.
///
/// Removing the property from the output is not enough: a filter reveals it by
/// which rows match, a sort through the cursor, and an aggregate or a group
/// through its result.
pub(super) fn ensure_readable(property: &ApiName, redactions: &[ApiName]) -> Result<(), Error> {
    if redactions.contains(property) {
        return Err(Error::policy_denied(format!(
            "cannot use '{property}': the property is redacted for this caller"
        )));
    }
    Ok(())
}

/// Validate a caller's filter: it compiles and reads only visible properties.
pub(super) fn check_filter(
    object: &CompiledObjectType,
    filter: Option<&Filter>,
    redactions: &[ApiName],
) -> Result<(), Error> {
    let Some(filter) = filter else { return Ok(()) };
    compile_filter(object, filter)?
        .fields()
        .into_iter()
        .try_for_each(|field| ensure_readable(field.name(), redactions))
}

pub(super) fn check_sort(
    object: &CompiledObjectType,
    sort: &[Sort],
    redactions: &[ApiName],
) -> Result<(), Error> {
    for item in sort {
        declared(object, &item.property)?;
        ensure_readable(&item.property, redactions)?;
    }
    Ok(())
}

fn declared<'a>(
    object: &'a CompiledObjectType,
    property: &ApiName,
) -> Result<&'a CompiledProperty, Error> {
    object
        .property(property)
        .ok_or_else(|| Error::unknown_property(object, property))
}

/// Reject records whose identity the policy hides.
///
/// Every record and cursor carries its key, so a hidden key cannot be honored
/// by removing one value. Failing closed beats leaking it.
pub(super) fn check_identity_visible(
    object: &CompiledObjectType,
    redactions: &[ApiName],
) -> Result<(), Error> {
    match object
        .primary_key()
        .iter()
        .find(|key| redactions.contains(key))
    {
        None => Ok(()),
        Some(key) => Err(Error::policy_denied(format!(
            "records of '{object}' cannot be read: the policy redacts their key '{key}'"
        ))),
    }
}

/// Reject a cursor that cannot be valid for this object type.
pub(super) fn check_cursor(
    object: &CompiledObjectType,
    cursor: Option<&Cursor>,
) -> Result<(), Error> {
    let Some(cursor) = cursor else { return Ok(()) };
    cursor.check_token()?;
    object.require_identity().map(drop)
}

/// Reject a key that cannot name a record of this object type.
pub(super) fn check_key(object: &CompiledObjectType, key: &Key) -> Result<(), Error> {
    let declared = object.require_identity()?;
    if key.parts().len() == declared.len() {
        return Ok(());
    }
    Err(Error::validation(format!(
        "the key of '{object}' has {} values ({}), but {key} has {}",
        declared.len(),
        declared
            .iter()
            .map(ApiName::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        key.parts().len()
    )))
}

/// Reject a mutation that names a record its object type cannot identify.
pub(super) fn check_subject(object: &CompiledObjectType, mutation: &Mutation) -> Result<(), Error> {
    match mutation {
        Mutation::Create { .. } => Ok(()),
        Mutation::Upsert { .. } => object.require_identity().map(drop),
        Mutation::Update { primary_key, .. } | Mutation::Delete { primary_key, .. } => {
            check_key(object, primary_key)
        }
        Mutation::Batch { items } => items
            .iter()
            .try_for_each(|item| check_subject(object, item)),
    }
}

/// Validate a property used as a group key.
pub(super) fn check_group(
    object: &CompiledObjectType,
    property: &ApiName,
    redactions: &[ApiName],
) -> Result<(), Error> {
    declared(object, property)?;
    ensure_readable(property, redactions)
}

/// Validate an aggregation: names, types, output columns and visibility.
pub(super) fn check_aggregate(
    object: &CompiledObjectType,
    query: &AggregateQuery,
    redactions: &[ApiName],
) -> Result<(), Error> {
    check_filter(object, query.filter.as_ref(), redactions)?;
    let mut columns = BTreeSet::new();
    let mut claim = |column: &str| {
        if columns.insert(column.to_owned()) {
            Ok(())
        } else {
            Err(Error::validation(format!(
                "aggregate output names '{column}' twice"
            )))
        }
    };
    for field in &query.group_by {
        check_group(object, field, redactions)?;
        claim(field.as_str())?;
    }
    for aggregation in &query.aggregations {
        claim(&aggregation.alias)?;
        let function = aggregation.function;
        let Some(name) = &aggregation.property else {
            if function == AggregationFunction::Count {
                continue;
            }
            return Err(Error::validation(format!(
                "{} requires a property",
                function.as_sql_name()
            )));
        };
        let data_type = declared(object, name)?.data_type();
        ensure_readable(name, redactions)?;
        let supported = match function {
            AggregationFunction::Count => true,
            AggregationFunction::Sum | AggregationFunction::Avg => data_type.is_numeric(),
            AggregationFunction::Min | AggregationFunction::Max => data_type.is_ordered(),
        };
        if !supported {
            return Err(Error::validation(format!(
                "{} is not supported for {data_type:?} property '{name}'",
                function.as_sql_name()
            )));
        }
    }
    Ok(())
}

/// The state predicates a caller attached to a mutation, batch items included.
pub(super) fn caller_preconditions(mutation: &Mutation) -> Vec<&Filter> {
    match mutation {
        Mutation::Create { .. } => Vec::new(),
        Mutation::Update { preconditions, .. }
        | Mutation::Delete { preconditions, .. }
        | Mutation::Upsert { preconditions, .. } => preconditions.iter().collect(),
        Mutation::Batch { items } => items.iter().flat_map(caller_preconditions).collect(),
    }
}

/// Reject a field projection that names an undeclared property.
pub(super) fn check_fields(
    object: &CompiledObjectType,
    fields: Option<&[ApiName]>,
) -> Result<(), Error> {
    fields
        .unwrap_or_default()
        .iter()
        .try_for_each(|field| declared(object, field).map(drop))
}
