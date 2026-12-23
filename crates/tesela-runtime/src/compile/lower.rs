use super::*;

/// Check one property declaration.
pub(super) fn check_property(
    owner: &ApiName,
    owner_kind: &str,
    property: &Property,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let name = &property.api_name;
    let mut report = |message: String| {
        diagnostics.push(
            Diagnostic::error(DiagnosticCode::InvalidProperty, message).with_api_name(name.clone()),
        );
    };

    if property.data_type == DataType::Enum && property.allowed_values.is_none() {
        report(format!(
            "{owner_kind} '{owner}' declares enum property '{name}' without allowed_values, so it would accept anything"
        ));
    }
    if let DataType::Vector(dimension) = property.data_type
        && dimension == 0
    {
        report(format!(
            "{owner_kind} '{owner}' declares vector property '{name}' with dimension 0"
        ));
    }
    if let Some(allowed) = &property.allowed_values {
        if allowed.is_empty() {
            report(format!(
                "{owner_kind} '{owner}' declares property '{name}' with an empty allowed_values, which accepts nothing"
            ));
        }
        if property.is_required() && allowed.iter().any(Value::is_null) {
            report(format!(
                "{owner_kind} '{owner}' declares required property '{name}' whose allowed_values include null"
            ));
        }
    }
    if let Some(default) = &property.default {
        if default.is_null() && property.is_required() {
            report(format!(
                "{owner_kind} '{owner}' declares required property '{name}' defaulting to null"
            ));
        } else if !property.allows(default) {
            report(format!(
                "{owner_kind} '{owner}' declares property '{name}' defaulting to {default}, which its allowed_values do not include"
            ));
        }
    }

    diagnostics
}

/// Check that a declared primary key can identify records.
pub(super) fn check_primary_key(
    object_type: &ObjectType,
    properties: &[CompiledProperty],
    diagnostics: &mut Diagnostics,
) {
    let owner = &object_type.api_name;
    let mut report = |code, message: String| {
        diagnostics.push(Diagnostic::error(code, message).with_api_name(owner.clone()));
    };
    for (index, name) in object_type.primary_key.iter().enumerate() {
        if object_type.primary_key[..index].contains(name) {
            report(
                DiagnosticCode::InvalidObjectType,
                format!("object type '{owner}' names '{name}' twice in its primary key"),
            );
            continue;
        }
        let Some(property) = properties
            .iter()
            .find(|property| property.api_name == *name)
        else {
            report(
                DiagnosticCode::BrokenReference,
                format!(
                    "object type '{owner}' has primary key '{name}', which is not one of its properties"
                ),
            );
            continue;
        };
        if property.nullable {
            report(
                DiagnosticCode::InvalidObjectType,
                format!(
                    "object type '{owner}' has nullable primary key '{name}'; a record's identity cannot be absent"
                ),
            );
        }
        if !property.data_type.is_ordered() {
            report(
                DiagnosticCode::InvalidObjectType,
                format!(
                    "object type '{owner}' has primary key '{name}' of type {:?}; an identity must be a scalar",
                    property.data_type
                ),
            );
        }
    }
}

/// Lower a list of IR properties into compiled form.
pub(super) fn compile_properties(
    properties: &[Property],
    origin: &PropertyOrigin,
) -> Vec<CompiledProperty> {
    properties
        .iter()
        .enumerate()
        .map(|(index, property)| {
            compile_property(PropertyId::new(index as u32), property, origin.clone())
        })
        .collect()
}

/// Re-home a trait's compiled property on an object type.
///
/// A trait's properties are compiled once, against the trait, and then adopted
/// by every object type that declares it. Adoption re-stamps the id — property
/// ids are type-local — and records the origin, so a collision between a trait
/// property and a declared one can name the trait it came from.
pub(super) fn adopt_property(
    property: &CompiledProperty,
    id: PropertyId,
    origin: PropertyOrigin,
) -> CompiledProperty {
    CompiledProperty {
        id,
        api_name: property.api_name.clone(),
        display: property.display.clone(),
        description: property.description.clone(),
        data_type: property.data_type,
        nullable: property.nullable,
        default: property.default.clone(),
        allowed_values: property.allowed_values.clone(),
        origin,
        tags: property.tags.clone(),
    }
}

/// Lower one IR property into compiled form.
pub(super) fn compile_property(
    id: PropertyId,
    property: &Property,
    origin: PropertyOrigin,
) -> CompiledProperty {
    CompiledProperty {
        id,
        api_name: property.api_name.clone(),
        display: property.display.clone(),
        description: property.description.clone(),
        data_type: property.data_type,
        nullable: property.nullable == Some(true),
        default: property.default.clone(),
        allowed_values: property
            .allowed_values
            .as_ref()
            .map(|values| Arc::from(values.as_slice())),
        origin,
        tags: property.tags.clone(),
    }
}
