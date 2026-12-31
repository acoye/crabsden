use crabsden::crate_target;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn write(base: &Path, file: &str, body: &str) {
    let src = base.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join(file), body).unwrap();
}

#[test]
fn library_callers_can_construct_both_formats_and_observe_nan_classification() {
    let dir = tempfile::tempdir().unwrap();
    let provider = dir.path().join("provider");
    write(
        &provider,
        "lib.rt",
        r#"
use core::num::MaybeNan as Value;
pub mod narrow;
pub fn bits(x: Value<f64>) -> u64 { x.to_bits() }
pub fn magnitude(x: f64, y: f64) -> Value<f64> {
    let (a,b) = (Value::new(x),Value::new(y));
    (a*a + b*b).sqrt() / Value::new(2.0)
}
pub fn infinity() -> Value<f64> {
    Value::new(1.0) / Value::new(0.0)
}
"#,
    );
    write(
        &provider,
        "narrow.rt",
        r#"
pub fn fused(a: f32, b: f32, bias: f32) -> ::std::num::MaybeNan<f32> {
    use core::num::MaybeNan;
    MaybeNan::new(a).mul_add(MaybeNan::new(b), MaybeNan::new(bias))
}
"#,
    );
    write(
        dir.path(),
        "main.rt",
        r#"
use provider::__rr_maybe_nan::MaybeNan as V;
fn main() {
    const ZERO: V<f64> = V::new(-0.0);
    let positive = V::new(0.0f64);
    assert_eq!(core::mem::size_of::<V<f32>>(), 4);
    assert_eq!(core::mem::size_of::<V<f64>>(), 8);
    assert_eq!(provider::bits(ZERO.sqrt()), 1u64 << 63);
    assert_eq!(provider::bits(positive.min(ZERO)), 1u64 << 63);
    assert_eq!(provider::bits(ZERO.max(positive)), 0);
    assert_eq!(provider::bits(provider::magnitude(6.0,8.0)), 5.0f64.to_bits());
    assert_eq!(provider::bits(provider::infinity()), f64::INFINITY.to_bits());
    let nan = V::new(f64::from_bits(0xfff0000000000001));
    assert!(nan.is_nan() && nan != nan && (ZERO / positive).is_nan());
    assert_eq!(provider::bits(nan), f64::NAN.to_bits());
    assert_eq!(provider::bits(V::new(-4.0f64).sqrt()), f64::NAN.to_bits());
    assert_eq!(provider::bits(nan.min(ZERO)), 1u64 << 63);
    assert_eq!(provider::bits(positive.max(nan)), 0);
    assert_eq!(provider::bits(V::new(f64::from_bits(1))), 1);
    assert_eq!(V::new(f32::from_bits(1)).to_bits(), 1);
    assert_eq!(V::new(f32::from_bits(0xffc00042)).to_bits(), f32::NAN.to_bits());
    assert!((V::new(f32::MAX) + V::new(f32::MAX)) == V::new(f32::INFINITY));
    let x = f32::from_bits(0x3f800001);
    let y = f32::from_bits(0x3f7ffffe);
    let residual = provider::narrow::fused(x,y,-1.0);
    assert_eq!(residual.to_bits(), (-f32::from_bits((127-46)<<23)).to_bits());
    let widened: V<f64> = residual.into();
    assert_eq!(provider::bits(widened),(-f64::from_bits((1023-46)<<52)).to_bits());
    let a = V::new(f64::from_bits(0x3ff0000000000001));
    let b = V::new(f64::from_bits(0x3feffffffffffffe));
    assert_eq!(a.mul_add(b,V::new(-1.0)).to_bits(), (-f64::from_bits((1023-104)<<52)).to_bits());
    let mut n = V::new(-5.5f32);
    assert_eq!(n.round().to_bits(),(-6.0f32).to_bits());
    n += V::new(3.0);
    n *= V::new(4.0);
    n %= V::new(3.0);
    assert_eq!((-n).to_bits(),1.0f32.to_bits());
}"#,
    );
    let deps = BTreeMap::from([("provider".into(), provider)]);
    let package = crate_target::with_dependencies(dir.path(), "caller", None, &deps).unwrap();
    assert_eq!(
        package
            .file("deps/provider/src/lib.rs")
            .unwrap()
            .matches("pub mod __rr_maybe_nan")
            .count(),
        1
    );
    assert!(
        !package
            .file("src/main.rs")
            .unwrap()
            .contains("pub mod __rr_maybe_nan")
    );
    let output = dir.path().join("out");
    package.publish(&output).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");

    // Independent crate-local wrappers must not cross the API by accident.
    write(
        dir.path(),
        "main.rt",
        "use core::num::MaybeNan; fn main() { provider::bits(MaybeNan::new(1.0f64)); }",
    );
    let error = crate_target::with_dependencies(dir.path(), "caller", None, &deps).unwrap_err();
    assert_eq!(error.code, "rustc");
}

#[test]
fn refuses_missing_conversions_and_non_floating_types() {
    let dir = tempfile::tempdir().unwrap();
    for bad in [
        "fn f() -> MaybeNan<u32> { MaybeNan::new(1) }",
        "fn f() -> MaybeNan<f64> { 2.0f64 }",
        "fn f(x: MaybeNan<f32>) -> f32 { x }",
        "fn f(x: MaybeNan<f32>, y: MaybeNan<f64>) { let _ = x + y; }",
        "fn f(x: MaybeNan<f32>) { let _ = x.0; }",
    ] {
        write(
            dir.path(),
            "lib.rt",
            &format!("use core::num::MaybeNan; {bad}"),
        );
        let err = crate_target::to_rust(dir.path(), "float_demo", None).unwrap_err();
        assert_eq!(err.code, "rustc", "{bad}");
    }
    write(dir.path(), "lib.rt", "mod other; use core::num::MaybeNan;");
    write(dir.path(), "other.rs", "pub fn __rr_maybe_nan() {}");
    assert_eq!(
        crate_target::to_rust(dir.path(), "float_demo", None)
            .unwrap_err()
            .code,
        "maybe-nan"
    );
}

#[test]
fn preserves_user_types_names_and_local_shadows() {
    for source in [
        "struct MaybeNan(u8); fn local() -> MaybeNan { MaybeNan(4) }",
        "mod core { pub mod num { pub struct MaybeNan; } } use core::num::MaybeNan;",
        "mod alt { pub mod num { pub struct MaybeNan; } }
         fn local() { use crate::alt as std; use std::num::MaybeNan; let _ = MaybeNan; }",
        "fn literal() -> &'static str { \"core::num::MaybeNan\" }",
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "lib.rt", source);
        let pkg = crate_target::to_rust(dir.path(), "float_demo", None).unwrap();
        assert_eq!(pkg.file("src/lib.rs").unwrap().trim(), source.trim());
    }
}
