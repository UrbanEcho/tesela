//! Canonical scalar keys derived from [`Value`]s.
//!
//! A [`Key`] is the hashable, totally-ordered projection of a [`Value`] that
//! Tesela uses wherever a value must serve as an identity or a map key:
//! record primary keys, `IN` filter sets, aggregation group keys, and set
//! operations over result pages.
//!
//! The point of the type is to make those paths allocation-free and
//! *consistent*. Ordering, equality and hashing all agree with [`Value`]:
//! numbers compare by magnitude, so `1` and `1.0` are one key. Scalar keys carry
//! no heap allocation beyond a shared `Arc` for strings.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::number::Number;
use crate::value::Value;

/// A canonical, hashable, totally-ordered projection of a [`Value`].
///
/// Scalar JSON values map to their natural variants. Arrays and objects, which
/// have no meaningful scalar identity, are canonicalised to their compact JSON
/// encoding in [`Key::Bytes`] so that every `Value` has a `Key` and equality is
/// still exact.
///
/// Ordering is total and consistent with equality. The variant order is a
/// deliberate, stable contract (`Null < Bool < Number < String < Bytes`) so that
/// ordering group keys produces deterministic output. Numbers order by
/// magnitude across all three representations.
/// ## Serialization
///
/// A `Key` serializes as the JSON value it was built from — `Key::string("a")`
/// becomes `"a"`, `Key::I64(1)` becomes `1` — rather than as a tagged enum.
/// This keeps a record's primary key flat on the wire and over the Python
/// boundary, matching the `Value` it replaced. [`Serialize`] and
/// [`Deserialize`] are hand-written because `Arc<str>` and `Arc<[u8]>` have no
/// serde impls; the round trip is exact for every variant.
#[derive(Debug, Clone)]
pub enum Key {
    /// JSON `null`.
    Null,
    /// A boolean.
    Bool(bool),
    /// A signed integer.
    I64(i64),
    /// An unsigned integer that does not fit in `i64`.
    U64(u64),
    /// A float, stored by bit pattern with `-0.0` canonicalised to `0.0` and all
    /// NaNs canonicalised to a single quiet NaN.
    F64(Bits),
    /// A string.
    Str(Arc<str>),
    /// The canonical JSON encoding of a value with no scalar identity.
    Bytes(Arc<[u8]>),
}

/// An `f64` that is `Eq`, `Hash` and `Ord`.
///
/// NaN is canonicalised so that `Eq` stays reflexive and hashing is stable;
/// `-0.0` is normalised to `0.0` so that `Eq` agrees with the numeric ordering.
#[derive(Debug, Clone, Copy)]
pub struct Bits(u64);

impl Bits {
    /// Canonicalise a float into its comparable bit pattern.
    #[must_use]
    pub fn new(value: f64) -> Self {
        if value.is_nan() {
            // One quiet NaN for every NaN payload.
            return Self(f64::NAN.to_bits());
        }
        if value == 0.0 {
            // Collapse -0.0 onto 0.0.
            return Self(0f64.to_bits());
        }
        Self(value.to_bits())
    }

    /// The original float.
    #[must_use]
    pub fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

impl PartialEq for Bits {
    fn eq(&self, other: &Self) -> bool {
        // Bit patterns are already canonical, so bit equality is value equality.
        self.0 == other.0
    }
}

impl Eq for Bits {}

impl std::hash::Hash for Bits {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl PartialOrd for Bits {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Bits {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        Number::Float(self.get()).compare(Number::Float(other.get()))
    }
}

impl From<f64> for Bits {
    fn from(value: f64) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for Bits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.get())
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Key {}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        if let (Some(left), Some(right)) = (self.number(), other.number()) {
            return left.compare(right);
        }
        match (self, other) {
            (Self::Bool(left), Self::Bool(right)) => left.cmp(right),
            (Self::Str(left), Self::Str(right)) => left.cmp(right),
            (Self::Bytes(left), Self::Bytes(right)) => left.cmp(right),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

impl std::hash::Hash for Key {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u8(self.rank());
        match self {
            Self::Null => {}
            Self::Bool(value) => value.hash(state),
            Self::Str(value) => value.hash(state),
            Self::Bytes(value) => value.hash(state),
            Self::I64(_) | Self::U64(_) | Self::F64(_) => {
                state.write_u64(self.number().map_or(0, Number::hash_word));
            }
        }
    }
}

impl Key {
    /// Position of the variant in the key order; every number shares one.
    pub(crate) const fn rank(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Bool(_) => 1,
            Self::I64(_) | Self::U64(_) | Self::F64(_) => 2,
            Self::Str(_) => 3,
            Self::Bytes(_) => 4,
        }
    }

    pub(crate) fn number(&self) -> Option<Number> {
        match self {
            Self::I64(value) => Some(Number::Signed(*value)),
            Self::U64(value) => Some(Number::Unsigned(*value)),
            Self::F64(bits) => Some(Number::Float(bits.get())),
            _ => None,
        }
    }

    /// The JSON type name of this key, for diagnostics.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::I64(_) | Self::U64(_) | Self::F64(_) => "number",
            Self::Str(_) => "string",
            Self::Bytes(_) => "struct",
        }
    }

    /// Whether this key is the null key.
    #[must_use]
    pub const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// The key as a string slice, when it is one.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(value) => Some(value),
            _ => None,
        }
    }

    /// The key as a float, widening integers.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::I64(value) => Some(*value as f64),
            Self::U64(value) => Some(*value as f64),
            Self::F64(bits) => Some(bits.get()),
            _ => None,
        }
    }

    /// The key as a signed integer, when it is one.
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::I64(value) => Some(*value),
            Self::U64(value) => i64::try_from(*value).ok(),
            _ => None,
        }
    }

    /// Build a key from an owned string.
    #[must_use]
    pub fn string<S: AsRef<str>>(value: S) -> Self {
        Self::Str(Arc::from(value.as_ref()))
    }

    /// Build a key from a float.
    #[must_use]
    pub fn float(value: f64) -> Self {
        Self::F64(Bits::new(value))
    }

    /// Recover the [`Value`] this key was projected from.
    ///
    /// This is the inverse of [`Key::from`] for every scalar variant. A
    /// [`Key::Bytes`] round-trips by re-parsing the JSON it encodes, so the
    /// result always compares equal to the original value under [`Value`]'s
    /// equality — though not necessarily bit-for-bit for a float, since
    /// canonicalisation collapses `-0.0` and NaN payloads.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::null(),
            Self::Bool(value) => Value::bool(*value),
            Self::I64(value) => Value::integer(*value),
            Self::U64(value) => Value::new(serde_json::Value::from(*value)),
            Self::F64(bits) => Value::float(bits.get()),
            Self::Str(value) => Value::string(value.as_ref()),
            Self::Bytes(value) => serde_json::from_slice(value)
                .map(Value::new)
                .unwrap_or_else(|_| Value::string(String::from_utf8_lossy(value).into_owned())),
        }
    }
}

impl From<&Value> for Key {
    fn from(value: &Value) -> Self {
        use serde_json::Value as Json;
        match &value.0 {
            Json::Null => Self::Null,
            Json::Bool(value) => Self::Bool(*value),
            Json::Number(number) => match number.as_i64() {
                Some(value) => Self::I64(value),
                None => match number.as_u64() {
                    Some(value) => Self::U64(value),
                    None => Self::F64(Bits::new(number.as_f64().unwrap_or(f64::NAN))),
                },
            },
            Json::String(value) => Self::Str(Arc::from(value.as_str())),
            // Arrays and objects have no scalar identity. `serde_json` writes
            // object keys in sorted order, so the encoding is canonical for a
            // given map regardless of insertion order.
            other => Self::Bytes(Arc::from(
                serde_json::to_string(other)
                    .unwrap_or_default()
                    .into_bytes()
                    .into_boxed_slice(),
            )),
        }
    }
}

impl From<Value> for Key {
    fn from(value: Value) -> Self {
        Self::from(&value)
    }
}

/// Why a [`Value`] could not be used as an identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// The value is `null`, which is never a valid identity.
    NullKey,
    /// The value is an array or object, which has no scalar identity.
    NotScalar,
    /// The value is a float, which is not a stable identity.
    FloatKey,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NullKey => "a null value cannot be a primary key",
            Self::NotScalar => "an array or object cannot be a primary key",
            Self::FloatKey => "a float cannot be a primary key",
        })
    }
}

impl std::error::Error for KeyError {}

impl Key {
    /// Build a strict *identity* key, rejecting values that are not stable
    /// identities.
    ///
    /// Use this for primary keys, where a float or a nested structure is a
    /// modelling error rather than something to encode. This is deliberately an
    /// inherent method rather than a `TryFrom` impl: the blanket
    /// `TryFrom`-from-`Into` impl would make it unreachable alongside
    /// `From<&Value>`.
    pub fn identity(value: &Value) -> Result<Self, KeyError> {
        match Self::from(value) {
            Self::Null => Err(KeyError::NullKey),
            Self::F64(_) => Err(KeyError::FloatKey),
            Self::Bytes(_) => Err(KeyError::NotScalar),
            key => Ok(key),
        }
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::I64(value) => serializer.serialize_i64(*value),
            Self::U64(value) => serializer.serialize_u64(*value),
            Self::F64(bits) => serializer.serialize_f64(bits.get()),
            Self::Str(value) => serializer.serialize_str(value),
            // `Bytes` holds the canonical JSON this key was built from, so it
            // round-trips by re-emitting that JSON.
            Self::Bytes(value) => {
                let decoded: serde_json::Value =
                    serde_json::from_slice(value).map_err(serde::ser::Error::custom)?;
                decoded.serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Deserialization goes through `serde_json::Value`, so `Key` is only
        // deserializable from a self-describing format. Every Tesela boundary
        // is JSON.
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(Self::from(&Value::new(value)))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => f.write_str("null"),
            Self::Bool(value) => write!(f, "{value}"),
            Self::I64(value) => write!(f, "{value}"),
            Self::U64(value) => write!(f, "{value}"),
            Self::F64(bits) => write!(f, "{}", bits.get()),
            Self::Str(value) => f.write_str(value),
            Self::Bytes(value) => f.write_str(&String::from_utf8_lossy(value)),
        }
    }
}

#[cfg(test)]
#[path = "key_tests.rs"]
mod tests;
