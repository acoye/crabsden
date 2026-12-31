//! Compare source and projected crates with names that collide only after flattening.
use crabsden::{project, to_rust};
use std::{fs, path::Path, process::Command};

fn fixture(root: &Path, text: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='fixture'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), text).unwrap();
}

#[test]
fn identity_survives_aliases_patterns_function_values_and_different_result_types() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let input = dir.join("input");
    fixture(
        &input,
        r#"
        mod a {
            pub type Result<T> = std::result::Result<T, u16>;
            pub const FLAG: u8 = 3;
            pub fn read(x: u8) -> Result<u16> {
                if x == FLAG { Err(257) } else { Ok(u16::from(x)) }
            }
        }
        mod b {
            pub type Result<T> = std::result::Result<T, bool>;
            pub const FLAG: u8 = 5;
            pub fn read(x: u8) -> Result<u16> {
                match x { FLAG => Err(false), _ => Ok(u16::from(x) + 10) }
            }
        }
        mod api { pub use super::b::read as second; }
        pub mod app {
            use super::a::read as first;
            use super::api::second;
            pub fn run(x: u8) -> (u16,u16,u8,u8) {
                let crabsden_flat_fn_1 = second;
                let a = first(x).unwrap_or(300);
                let b = crabsden_flat_fn_1(x).unwrap_or(400);
                (a, b, super::b::FLAG, super::a::FLAG)
            }
        }
    "#,
    );
    let migrate = || project::convert(&input, "converted", Some("crate::app::run"), false, None);
    let rt = migrate().unwrap();
    assert_eq!(
        rt.report().resolution,
        migrate().unwrap().report().resolution
    );
    let renamed = &rt.report().resolution.as_ref().unwrap().renamed;
    assert_eq!(renamed.len(), 3);
    for id in ["crate::b::FLAG", "crate::b::read", "crate::b::Result"] {
        assert!(rt.file("src/lib.rt").unwrap().contains(&renamed[id]));
    }
    assert_ne!(renamed["crate::b::read"], "crabsden_flat_fn_1");
    to_rust(rt.file("src/lib.rt").unwrap(), "converted")
        .unwrap()
        .publish(&dir.join("converted"))
        .unwrap();
    fs::write(dir.join("Cargo.toml"), "[package]\nname='compare'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nfixture={path='input'}\nconverted={path='converted'}\n").unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(
        dir.join("src/main.rs"),
        r#"
        fn main(){
            for x in 0..=u8::MAX {
                let expected=(if x==3{300}else{x as u16},if x==5{400}else{x as u16+10},5,3);
                assert_eq!(fixture::app::run(x), expected);
                assert_eq!(converted::run(x), expected);
            }
        }
    "#,
    )
    .unwrap();
    let result = Command::new(env!("CARGO"))
        .args(["run", "--offline", "--quiet"])
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.join("build"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn inherited_lint_stays_on_the_renamed_constant() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(
        tmp.path(),
        r#"
        const LIMIT: usize = 8;
        mod nested {
            #![forbid(unsafe_code)]
            pub const LIMIT: usize = 3;
        }
        pub fn run() -> usize { LIMIT - nested::LIMIT }
        "#,
    );
    let rt = project::convert(tmp.path(), "converted", Some("run"), false, None).unwrap();
    let name = &rt.report().resolution.as_ref().unwrap().renamed["crate::nested::LIMIT"];
    let code = rt.file("src/lib.rt").unwrap();
    assert_eq!(code.matches(name).count(), 2);
    let rust = to_rust(code, "converted").unwrap();
    let source = rust.file("src/lib.rs").unwrap();
    let file = syn::parse_file(source).unwrap();
    assert!(file.items.iter().any(|item| matches!(item,
        syn::Item::Const(c) if c.ident == name.as_str() && c.attrs.iter().any(|attr|
            attr.path().is_ident("forbid") &&
            attr.parse_args::<syn::Ident>().is_ok_and(|lint| lint == "unsafe_code"))
    )));
    crabsden::checks::compile(rust).unwrap();
}

#[test]
fn keeps_selected_name_and_avoids_existing_helper_bindings() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(
        tmp.path(),
        r#"
        mod a {pub fn run(n: u16) -> u16 { n + 1 }}
        pub mod app {pub fn run(crabsden_flat_fn_0: u16) -> u16 { crate::a::run(crabsden_flat_fn_0) }}
    "#,
    );
    let rt = project::convert(
        tmp.path(),
        "converted",
        Some("crate::app::run"),
        false,
        None,
    )
    .unwrap();
    let renamed = &rt.report().resolution.as_ref().unwrap().renamed;
    assert_eq!(renamed.len(), 1);
    assert_ne!(renamed["crate::a::run"], "crabsden_flat_fn_0");
    crabsden::checks::compile(to_rust(rt.file("src/lib.rt").unwrap(), "converted").unwrap())
        .unwrap();
}

#[test]
fn rejects_implicit_capture_of_a_renamed_constant_and_ambiguous_origins() {
    for (source, code) in [
        (
            r#"mod a {pub const N:u8=1;} mod b {pub const N:u8=2;pub fn text()->String{format!("{N}")}} mod app {pub fn run()->(u8,String){(crate::a::N,crate::b::text())}}"#,
            "format-capture",
        ),
        (
            "mod a {pub fn f(){} pub fn f(){}} mod app {pub fn run(){crate::a::f()}}",
            "ambiguous-dependency",
        ),
        (
            "mod a {pub static S:u8=1;} mod b {pub static S:u8=2;} mod app {pub fn run()->u8{crate::a::S+crate::b::S}}",
            "module-collision",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        fixture(tmp.path(), source);
        assert_eq!(
            project::convert(
                tmp.path(),
                "converted",
                Some("crate::app::run"),
                false,
                None
            )
            .unwrap_err()
            .code,
            code
        );
    }
}
