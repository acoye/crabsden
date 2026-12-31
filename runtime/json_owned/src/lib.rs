//! Check the binding and the derive feature used by generated record parsers.
include!("bridge.rs");

#[test]
fn strict_fields() {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Settings {
        size: u32,
    }
    assert_eq!(parse_owned::<Settings>(br#"{"size":3}"#).unwrap().size, 3);
    assert!(parse_owned::<Settings>(br#"{"size":3,"size":4}"#).is_err());
}
