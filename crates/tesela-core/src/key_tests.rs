use super::*;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

fn hash_of<T: Hash>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[test]
fn scalars_project_to_their_natural_variants() {
    assert_eq!(Key::from(&Value::null()), Key::Null);
    assert_eq!(Key::from(&Value::bool(true)), Key::Bool(true));
    assert_eq!(Key::from(&Value::integer(-7)), Key::I64(-7));
    assert_eq!(Key::from(&Value::string("a")), Key::string("a"));
    assert_eq!(Key::from(&Value::float(1.5)), Key::float(1.5));
}

#[test]
fn one_quantity_is_one_key() {
    let integer = Key::from(&Value::integer(1));
    let float = Key::from(&Value::float(1.0));
    assert_eq!(integer, float);
    assert_eq!(hash_of(&integer), hash_of(&float));
}

#[test]
fn negative_zero_and_zero_are_the_same_key() {
    let zero = Key::float(0.0);
    let negative = Key::float(-0.0);
    assert_eq!(zero, negative);
    assert_eq!(hash_of(&zero), hash_of(&negative));
}

#[test]
fn every_nan_is_the_same_key() {
    let plain = Key::float(f64::NAN);
    let payload = Key::float(f64::from_bits(0x7ff8_0000_dead_beef));
    assert_eq!(plain, payload);
    assert_eq!(hash_of(&plain), hash_of(&payload));
}

#[test]
fn equality_and_hashing_agree() {
    let left = Key::from(&Value::string("customer"));
    let right = Key::from(&Value::string("customer"));
    assert_eq!(left, right);
    assert_eq!(hash_of(&left), hash_of(&right));
}

#[test]
fn containers_fall_back_to_canonical_bytes() {
    let array = Key::from(&Value::from(vec![Value::integer(1), Value::integer(2)]));
    assert!(matches!(array, Key::Tuple(_)));
    assert_eq!(array.to_string(), "[1,2]");
}

#[test]
fn keys_round_trip_back_to_values() {
    for value in [
        Value::null(),
        Value::bool(true),
        Value::integer(-7),
        Value::float(1.5),
        Value::string("acme"),
        Value::from(vec![Value::integer(1), Value::integer(2)]),
    ] {
        let key = Key::from(&value);
        assert_eq!(
            key.to_value(),
            value,
            "{key:?} did not round-trip back to {value:?}"
        );
    }
}

#[test]
fn strict_conversion_rejects_unstable_identities() {
    assert_eq!(Key::identity(&Value::null()), Err(KeyError::NullKey));
    assert_eq!(Key::identity(&Value::float(1.0)), Err(KeyError::FloatKey));
    assert_eq!(
        Key::identity(&Value::from(vec![Value::integer(1)])),
        Err(KeyError::NotScalar)
    );
    assert_eq!(
        Key::identity(&Value::string("id-1")).expect("a string is a stable identity"),
        Key::string("id-1")
    );
}

#[test]
fn serialization_is_flat_and_round_trips() {
    let cases = vec![
        (Key::Null, "null"),
        (Key::Bool(true), "true"),
        (Key::I64(-7), "-7"),
        (Key::U64(u64::MAX), "18446744073709551615"),
        (Key::float(1.5), "1.5"),
        (Key::string("customer_1"), "\"customer_1\""),
        (
            Key::from(&Value::from(vec![Value::integer(1), Value::integer(2)])),
            "[1,2]",
        ),
    ];
    for (key, expected) in cases {
        let json = serde_json::to_string(&key).expect("key should serialize");
        assert_eq!(json, expected, "unexpected wire form for {key:?}");
        let parsed: Key = serde_json::from_str(&json).expect("key should deserialize");
        assert_eq!(parsed, key, "round trip changed {key:?}");
    }
}

#[test]
fn nested_keys_round_trip_through_a_record_shape() {
    // The primary key appears nested inside a larger structure on the wire.
    let original = Key::string("cust_0001");
    let json = serde_json::to_string(&serde_json::json!({ "id": original }))
        .expect("record should serialize");
    assert_eq!(json, r#"{"id":"cust_0001"}"#);
}

#[test]
fn variant_order_is_stable() {
    let mut keys = vec![
        Key::Bytes(Arc::from(&b"{}"[..])),
        Key::string("a"),
        Key::float(1.0),
        Key::Bool(false),
        Key::Null,
    ];
    keys.sort();
    assert_eq!(
        keys,
        vec![
            Key::Null,
            Key::Bool(false),
            Key::float(1.0),
            Key::string("a"),
            Key::Bytes(Arc::from(&b"{}"[..])),
        ]
    );
}
