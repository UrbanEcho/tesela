//! The one numeric order shared by equality, ordering and hashing.
//!
//! JSON carries a number as a signed integer, an unsigned integer or a float.
//! The representation is an encoding detail: `5`, `5.0` and an unsigned `5` are
//! the same quantity, and a filter, a sort, a group and a cursor must all agree
//! on that. Mixed comparisons are exact, so integers beyond 2^53 never collapse
//! onto a neighbouring float.

use std::cmp::Ordering;

/// 2^64, the first float above every unsigned integer.
const ABOVE_U64: f64 = 18_446_744_073_709_551_616.0;
/// -2^63, the smallest signed integer.
const LOWEST_I64: f64 = -9_223_372_036_854_775_808.0;

/// A number read in place from its representation.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Number {
    /// A signed integer.
    Signed(i64),
    /// An unsigned integer.
    Unsigned(u64),
    /// A float.
    Float(f64),
}

impl Number {
    #[inline]
    pub(crate) fn from_json(number: &serde_json::Number) -> Self {
        if let Some(value) = number.as_i64() {
            Self::Signed(value)
        } else if let Some(value) = number.as_u64() {
            Self::Unsigned(value)
        } else {
            Self::Float(number.as_f64().unwrap_or(f64::NAN))
        }
    }

    /// Compare two JSON numbers, reading equal representations directly.
    #[inline]
    pub(crate) fn compare_json(left: &serde_json::Number, right: &serde_json::Number) -> Ordering {
        if left.is_f64()
            && right.is_f64()
            && let (Some(left), Some(right)) = (left.as_f64(), right.as_f64())
        {
            return compare_floats(left, right);
        }
        if let (Some(left), Some(right)) = (left.as_i64(), right.as_i64()) {
            return left.cmp(&right);
        }
        Self::from_json(left).compare(Self::from_json(right))
    }

    /// The exact integer this number equals, when it is one.
    fn integer(self) -> Option<i128> {
        match self {
            Self::Signed(value) => Some(i128::from(value)),
            Self::Unsigned(value) => Some(i128::from(value)),
            Self::Float(value) => ((LOWEST_I64..ABOVE_U64).contains(&value)
                && value.trunc() == value)
                .then_some(value as i128),
        }
    }

    /// Compare by magnitude. NaN equals itself and follows every other number.
    #[inline]
    pub(crate) fn compare(self, other: Self) -> Ordering {
        match (self, other) {
            (Self::Signed(left), Self::Signed(right)) => left.cmp(&right),
            (Self::Float(left), Self::Float(right)) => compare_floats(left, right),
            _ => self.compare_mixed(other),
        }
    }

    /// Compare two different representations.
    #[cold]
    fn compare_mixed(self, other: Self) -> Ordering {
        match (self, other) {
            (Self::Float(left), right) => compare_integer(right, left).reverse(),
            (left, Self::Float(right)) => compare_integer(left, right),
            (left, right) => left.integer().cmp(&right.integer()),
        }
    }

    /// A word that is equal for numbers that compare equal.
    pub(crate) fn hash_word(self) -> u64 {
        match (self.integer(), self) {
            (Some(value), _) => value as u64,
            (None, Self::Float(value)) if value.is_nan() => f64::NAN.to_bits(),
            (None, Self::Float(value)) => value.to_bits(),
            (None, Self::Signed(_) | Self::Unsigned(_)) => 0,
        }
    }
}

/// Compare floats, with NaN equal to itself and after every other number.
///
/// Written as arithmetic on the comparison results: a sort compares values in an
/// unpredictable order, where a branch per outcome costs more than the work.
#[inline]
fn compare_floats(left: f64, right: f64) -> Ordering {
    let after = |one: f64, other: f64| (one > other) | (one.is_nan() & !other.is_nan());
    i8::from(after(left, right)).cmp(&i8::from(after(right, left)))
}

/// Compare an integer with a float without rounding the integer.
fn compare_integer(integer: Number, float: f64) -> Ordering {
    if float.is_nan() || float >= ABOVE_U64 {
        return Ordering::Less;
    }
    if float < LOWEST_I64 {
        return Ordering::Greater;
    }
    let whole = float.trunc();
    integer
        .integer()
        .cmp(&Some(whole as i128))
        .then_with(|| whole.partial_cmp(&float).unwrap_or(Ordering::Equal))
}
