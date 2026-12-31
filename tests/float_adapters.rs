use crabsden::forward;

const SOURCE: &str = r#"
pub struct Dial { pub heading: f32 }
pub fn orient(dial: Option<&Dial>) -> (f32, f32) {
    let Some(dial) = dial else { return (0., 1.) };
    dial.heading.to_radians().sin_cos()
}"#;

#[test]
fn float_adapters_require_the_resolved_receiver() {
    for source in [
        SOURCE.to_owned(),
        SOURCE.replace("f32", "f64"),
        "pub fn orient(x: f32) -> (f32, f32) { x.to_radians().sin_cos() }".into(),
        "pub fn orient(x: u8) -> (f64, f64) { (x as f64).sin_cos() }".into(),
        "pub fn orient() -> f32 { 90.0f32.to_radians() }".into(),
    ] {
        let pkg = crabsden::to_rattle(&source, "example", Some("orient"), false, None).unwrap();
        let rt = pkg.file("src/lib.rt").unwrap();
        assert!(
            pkg.report()
                .obligations
                .iter()
                .any(|o| o.contains("floating-point accuracy"))
        );
        crabsden::checks::compile(crabsden::to_rust(rt, "example").unwrap()).unwrap();
    }
}

#[test]
fn shadowed_option_names_rebinding_and_non_float_receivers_do_not_qualify() {
    for source in [
        SOURCE.replace("heading: f32", "heading: u32"),
        SOURCE.replace("let Some(dial)", "let dial = None; let Some(dial)"),
        SOURCE.replace("dial.heading", "let dial = 0; dial.heading"),
        SOURCE.replace("Some(dial)", "Some((dial,))"),
        SOURCE.replace("dial.heading", "dial.missing"),
        SOURCE.replace("sin_cos()", "sin_cos::<u32>()"),
        SOURCE.replace("to_radians()", "to_radians(0)"),
        SOURCE.replace("to_radians()", "to_radians::<f32>()"),
        SOURCE.replace("sin_cos()", "sin_cos(1)"),
        format!("pub struct f32; {SOURCE}"),
        format!("pub struct Some<T>(T); {SOURCE}"),
        format!("pub struct Option<T>(T); {SOURCE}"),
        format!("pub trait Invalid {{ fn sin_cos(self); }} {SOURCE}"),
        format!("pub trait Invalid {{ fn to_radians(self); }} {SOURCE}"),
        "fn orient<T>(x: T) { x.sin_cos(); }".into(),
    ] {
        let error = forward::lower(&source, Some("orient"), false).unwrap_err();
        assert!(
            matches!(error.code, "unresolved-method" | "ambiguous-method"),
            "{source}: {error}"
        );
    }
}
