//! Exercise the exact sources appended to generated programs. Only the
//! test harness and the optional caller bridge may depend on serde_json.
pub mod portable {
    include!("../src/modules/slice/json/runtime.rs");
    include!("../src/modules/slice/json/compact.rs");
    include!("../src/modules/slice/json/bridge.rs");
}

use portable::{crabsden_json_to_string, crabsden_json_to_vec, from_serde_json, to_serde_json};
use serde_json::{Value, json};

fn compare(value: Value) {
    let input = from_serde_json(&value).unwrap();
    assert_eq!(to_serde_json(&input), value);
    let expected = serde_json::to_string(&value).unwrap();
    let actual = crabsden_json_to_string(&input).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(actual.capacity(), expected.capacity());
    let bytes = crabsden_json_to_vec(&input).unwrap();
    let expected_bytes = serde_json::to_vec(&value).unwrap();
    assert_eq!(bytes, expected_bytes);
    assert_eq!(bytes.capacity(), expected_bytes.capacity());
}

#[test]
fn compact_sorted_objects_and_exact_escapes_in_values_and_keys() {
    let controls = (0..=127).map(char::from).collect::<String>();
    let text = format!("\u{2028}/雪\u{2029}🦀{controls}é\"\\\u{10ffff}");
    compare(json!({
        "最後": [1, null, true, false, {}, [], ""],
        "": {"\u{0000}": ["\u{0008}", "\u{000c}"]},
        (text.as_str()): [text, controls, "not / escaped", "e\u{301}"]
    }));
    for n in [0, 126, 127, 128, 129, 511, 4096] {
        compare(Value::String(format!(
            "{}\\\"\n{}",
            "a".repeat(n),
            "雪".repeat(n)
        )));
    }
}

#[test]
fn integer_extremes_and_fixed_decimal_boundaries() {
    compare(json!([
        i64::MIN,
        i64::MAX,
        u64::MAX,
        0,
        -1,
        9007199254740993_u64
    ]));
    for value in [
        0.0,
        -0.0,
        1.0,
        -1.0,
        1.25,
        0.1,
        1e-6,
        1e-5,
        1e-4,
        1e15,
        1e16,
        1e17,
        f64::MIN,
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        f64::from_bits(f64::MIN_POSITIVE.to_bits() - 1),
        f64::from_bits(1e-5_f64.to_bits() - 1),
        f64::from_bits(1e16_f64.to_bits() - 1),
    ] {
        compare(Value::from(value));
        compare(Value::from(-value));
    }
    for n in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        assert!(portable::CrabsdenJsonNumber::from_f64(n).is_none());
    }
}

#[test]
fn midpoint_decimals_use_the_even_final_digit() {
    let tie = 1_000_000_000_000_000_f64 + 0.25;
    let tree = from_serde_json(&Value::from(tie)).unwrap();
    assert_eq!(
        crabsden_json_to_string(&tree).unwrap(),
        "1000000000000000.2"
    );
    for offset in 0..512 {
        let value = f64::from_bits(tie.to_bits() + offset);
        compare(Value::from(value));
        compare(Value::from(-value));
    }
}

#[test]
fn bounded_binary64_sample_covers_every_exponent_and_power_of_two_neighbors() {
    let mut bits = 1_u64;
    for exponent in 0..2047_u64 {
        let base = exponent << 52;
        bits = bits.wrapping_mul(6364136223846793005).wrapping_add(1);
        let sample = base | (bits & ((1 << 52) - 1));
        for raw in [base.saturating_sub(1), base, base + 1, sample] {
            compare(Value::from(f64::from_bits(raw)));
            compare(Value::from(-f64::from_bits(raw)));
        }
    }
}

#[test]
fn standalone_encoder_round_trips_without_a_json_dependency() {
    let source = concat!(
        include_str!("../src/modules/slice/json/runtime.rs"),
        "\n",
        include_str!("../src/modules/slice/json/compact.rs"),
    );
    let rt =
        crabsden::to_rattle(source, "compact", Some("crabsden_json_to_vec"), false, None).unwrap();
    let package = crabsden::to_rust(rt.file("src/lib.rt").unwrap(), "compact").unwrap();
    assert!(!package.file("Cargo.toml").unwrap().contains("serde_json"));
    crabsden::checks::compile(package).unwrap();
}
