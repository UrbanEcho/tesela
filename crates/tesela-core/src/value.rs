//! Value wrapper for record data.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;
use std::ops::Deref;

use crate::number::Number;

/// A thin newtype around `serde_json::Value` that provides [`Ord`] support
/// so that values can be used as keys in `BTreeMap` when needed.
///
/// `Value` has a total order, consistent with its equality. Variants order as
/// `null < bool < number < string < array < object`; within a variant, values
/// compare naturally (numbers by magnitude, so `5` equals `5.0`; arrays by
/// length, then element-wise; objects by length, then entry-wise in key order).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
#[repr(transparent)]
pub struct Value(pub serde_json::Value);

impl Value {
    /// Create a `Value` from a `serde_json::Value`.
    pub fn new(v: serde_json::Value) -> Self {
        Self(v)
    }

    /// Create a null value.
    pub fn null() -> Self {
        Self(serde_json::Value::Null)
    }

    /// Create a string value.
    pub fn string<S: Into<String>>(s: S) -> Self {
        Self(serde_json::Value::String(s.into()))
    }

    /// Create a boolean value.
    pub fn bool(b: bool) -> Self {
        Self(serde_json::Value::Bool(b))
    }

    /// Create an integer value.
    pub fn integer(i: i64) -> Self {
        Self(serde_json::Value::from(i))
    }

    /// Create a float value.
    pub fn float(f: f64) -> Self {
        Self(serde_json::Value::from(f))
    }

    /// Returns `true` if this value is null.
    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }

    /// Returns the value as a string, if it is one.
    pub fn as_str(&self) -> Option<&str> {
        self.0.as_str()
    }

    /// Returns the value as an integer, if it is one.
    pub fn as_i64(&self) -> Option<i64> {
        self.0.as_i64()
    }

    /// Returns the value as a float, if it is one.
    pub fn as_f64(&self) -> Option<f64> {
        self.0.as_f64()
    }

    /// Returns the value as a bool, if it is one.
    pub fn as_bool(&self) -> Option<bool> {
        self.0.as_bool()
    }

    /// Returns the value as an array, if it is one.
    pub fn as_array(&self) -> Option<&Vec<serde_json::Value>> {
        self.0.as_array()
    }

    /// Returns the value as an object, if it is one.
    pub fn as_object(&self) -> Option<&serde_json::Map<String, serde_json::Value>> {
        self.0.as_object()
    }
}

impl Deref for Value {
    type Target = serde_json::Value;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<serde_json::Value> for Value {
    fn from(v: serde_json::Value) -> Self {
        Self(v)
    }
}

impl From<Value> for serde_json::Value {
    fn from(v: Value) -> Self {
        v.0
    }
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Self(serde_json::Value::String(s))
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Self(serde_json::Value::String(s.to_string()))
    }
}

impl From<i64> for Value {
    fn from(i: i64) -> Self {
        Self(serde_json::Value::from(i))
    }
}

impl From<f64> for Value {
    fn from(f: f64) -> Self {
        Self(serde_json::Value::from(f))
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Self(serde_json::Value::Bool(b))
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        cmp_json(&self.0, &other.0).is_eq()
    }
}

impl Eq for Value {}

impl PartialOrd for Value {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Ordering rank per JSON type, defining the cross-type order
/// `null < bool < number < string < array < object`.
const fn rank(value: &serde_json::Value) -> u8 {
    match value {
        serde_json::Value::Null => 0,
        serde_json::Value::Bool(_) => 1,
        serde_json::Value::Number(_) => 2,
        serde_json::Value::String(_) => 3,
        serde_json::Value::Array(_) => 4,
        serde_json::Value::Object(_) => 5,
    }
}

/// Compare two raw JSON values.
///
/// This is a free function rather than a method so that arrays and objects can
/// recurse into it directly, without wrapping each element in a [`Value`] — the
/// wrapper is what made the previous implementation allocate and clone on every
/// comparison.
fn cmp_json(left: &serde_json::Value, right: &serde_json::Value) -> Ordering {
    use serde_json::Value as Json;
    match (left, right) {
        (Json::Null, Json::Null) => Ordering::Equal,
        (Json::Bool(left), Json::Bool(right)) => left.cmp(right),
        (Json::Number(left), Json::Number(right)) => {
            Number::from_json(left).compare(Number::from_json(right))
        }
        (Json::String(left), Json::String(right)) => left.cmp(right),
        (Json::Array(left), Json::Array(right)) => left
            .len()
            .cmp(&right.len())
            .then_with(|| cmp_slices(left, right)),
        // `serde_json::Map` keeps its keys sorted, so zipping the two iterators
        // walks both in the same canonical order. No side is materialised.
        (Json::Object(left), Json::Object(right)) => left.len().cmp(&right.len()).then_with(|| {
            let mut left = left.iter();
            let mut right = right.iter();
            loop {
                match (left.next(), right.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some((left_key, left_value)), Some((right_key, right_value))) => {
                        match left_key.cmp(right_key) {
                            Ordering::Equal => {}
                            other => return other,
                        }
                        match cmp_json(left_value, right_value) {
                            Ordering::Equal => {}
                            other => return other,
                        }
                    }
                }
            }
        }),
        (left, right) => rank(left).cmp(&rank(right)),
    }
}

/// Compare two JSON arrays element-wise.
fn cmp_slices(left: &[serde_json::Value], right: &[serde_json::Value]) -> Ordering {
    let mut left = left.iter();
    let mut right = right.iter();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left), Some(right)) => match cmp_json(left, right) {
                Ordering::Equal => {}
                other => return other,
            },
        }
    }
}

impl Ord for Value {
    /// Compare two values without allocating.
    ///
    /// Ordering, equality and hashing agree: equal values hash equally.
    fn cmp(&self, other: &Self) -> Ordering {
        cmp_json(&self.0, &other.0)
    }
}

impl Default for Value {
    fn default() -> Self {
        Self::null()
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<Vec<Value>> for Value {
    fn from(v: Vec<Value>) -> Self {
        Self(serde_json::Value::Array(
            v.into_iter().map(|x| x.0).collect(),
        ))
    }
}

impl std::hash::Hash for Value {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        hash_json(&self.0, state);
    }
}

/// Hash a raw JSON value consistently with [`cmp_json`].
fn hash_json<H: std::hash::Hasher>(value: &serde_json::Value, state: &mut H) {
    use std::hash::Hash;
    state.write_u8(rank(value));
    match value {
        serde_json::Value::Null => {}
        serde_json::Value::Bool(value) => value.hash(state),
        serde_json::Value::Number(value) => {
            state.write_u64(Number::from_json(value).hash_word());
        }
        serde_json::Value::String(value) => value.hash(state),
        serde_json::Value::Array(items) => {
            items.len().hash(state);
            for item in items {
                hash_json(item, state);
            }
        }
        serde_json::Value::Object(entries) => {
            entries.len().hash(state);
            for (key, value) in entries {
                key.hash(state);
                hash_json(value, state);
            }
        }
    }
}
