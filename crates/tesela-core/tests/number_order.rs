//! Numbers order by magnitude whatever JSON representation carries them.

use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use tesela_core::{Key, KeySet, Value};

fn unsigned(value: u64) -> Value {
    Value::new(serde_json::Value::from(value))
}

/// Strictly increasing quantities, each with every representation it has.
fn ladder() -> Vec<Vec<Value>> {
    vec![
        vec![Value::float(-1e300)],
        vec![Value::integer(i64::MIN), Value::float(i64::MIN as f64)],
        vec![Value::integer(i64::MIN + 1)],
        vec![Value::float(-2.5)],
        vec![Value::integer(-1), Value::float(-1.0)],
        vec![Value::float(-0.5)],
        vec![Value::integer(0), Value::float(0.0), Value::float(-0.0)],
        vec![Value::float(0.5)],
        vec![Value::integer(3), Value::float(3.0)],
        vec![Value::float(3.5)],
        vec![Value::integer(5), Value::float(5.0)],
        vec![
            Value::integer(9_007_199_254_740_992),
            Value::float(9_007_199_254_740_992.0),
        ],
        vec![Value::integer(9_007_199_254_740_993)],
        vec![Value::integer(i64::MAX)],
        vec![unsigned(1 << 63), Value::float(9_223_372_036_854_775_808.0)],
        vec![unsigned(u64::MAX)],
        vec![Value::float(18_446_744_073_709_551_616.0)],
        vec![Value::float(1e300)],
    ]
}

fn hash_of(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[test]
fn every_pair_orders_by_magnitude() {
    let ladder = ladder();
    for (i, lefts) in ladder.iter().enumerate() {
        for (j, rights) in ladder.iter().enumerate() {
            for left in lefts {
                for right in rights {
                    let expected = i.cmp(&j);
                    let (left_key, right_key) = (Key::from(left), Key::from(right));
                    assert_eq!(left.cmp(right), expected, "value {left} vs {right}");
                    assert_eq!(left_key.cmp(&right_key), expected, "key {left} vs {right}");
                    assert_eq!(left_key.cmp_value(right), expected, "{left} vs {right}");
                    assert_eq!(left == right, expected == Ordering::Equal);
                }
            }
        }
    }
}

#[test]
fn equal_numbers_hash_equally_and_share_set_membership() {
    let ladder = ladder();
    let set: KeySet = ladder.iter().map(|same| Key::from(&same[0])).collect();
    assert_eq!(set.len(), ladder.len());
    for same in &ladder {
        for value in same {
            assert_eq!(hash_of(value), hash_of(&same[0]), "{value}");
            assert_eq!(hash_of(&Key::from(value)), hash_of(&Key::from(&same[0])));
            assert!(set.contains_value(value), "{value}");
        }
    }
}

#[test]
fn nested_numbers_follow_the_same_equality() {
    let integer = Value::new(serde_json::json!({"a": [1, 2]}));
    let float = Value::new(serde_json::json!({"a": [1.0, 2.0]}));
    assert_eq!(integer, float);
    assert_eq!(hash_of(&integer), hash_of(&float));
}
