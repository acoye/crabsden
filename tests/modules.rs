use crabsden::{batch, project};
use std::{fs, path::Path, process::Command};

fn write(base: &Path, path: &str, body: &str) {
    let path = base.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn fixture(dir: &Path) {
    write(
        dir,
        "Cargo.toml",
        "[package]\nname='fixture'\nversion='0.1.0'\nedition='2024'\n",
    );
    write(
        dir,
        "src/lib.rs",
        "mod math; mod api; pub mod view; mod unrelated { unsafe fn skip() {} }",
    );
    write(
        dir,
        "src/math/mod.rs",
        "pub mod scale; pub const LIMIT: u8 = 117;",
    );
    write(
        dir,
        "src/math/scale.rs",
        "pub fn triple(x: u8) -> u16 { if x < super::LIMIT { u16::from(x) * 3 } else { 0 } }",
    );
    write(
        dir,
        "src/api.rs",
        "pub(crate) use crate::math::scale::triple as scale;",
    );
    write(
        dir,
        "src/view.rs",
        "use super::api::scale as map; pub fn project(x: u8) -> u16 { map(x) }",
    );
}

#[test]
fn batch_tracks_reexports_and_compares_every_byte_with_the_original_crate() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let input = dir.join("input");
    let out = dir.join("pairs");
    fixture(&input);
    let result = batch::migrate(&input, &out, false).unwrap();
    assert_eq!(
        (result.inventory.functions, result.converted, result.failed),
        (2, 2, 0),
        "{result:?}"
    );
    let unit = result
        .inventory
        .files
        .iter()
        .find(|f| f.path == Path::new("src/view.rs"))
        .unwrap();
    let evidence = &unit.resolutions["project"];
    assert_eq!(evidence.selected, "crate::view::project");
    assert_eq!(
        evidence.modules,
        [
            "crate",
            "crate::api",
            "crate::math",
            "crate::math::scale",
            "crate::view"
        ]
    );
    assert_eq!(evidence.sources.len(), 5);
    for (path, hash) in &evidence.sources {
        assert!(path.is_relative() && input.join(path).is_file());
        assert_eq!(hash.len(), 64);
    }
    let attempt = result
        .attempts
        .iter()
        .find(|a| a.function == "project")
        .unwrap();
    let published = out.join(attempt.output.as_ref().unwrap());
    let resolved =
        project::convert(&input, "example", Some("crate::view::project"), false, None).unwrap();
    assert_eq!(resolved.report().resolution.as_ref(), Some(evidence));
    let generated = fs::read_to_string(published.join("rattle/src/lib.rt")).unwrap();
    assert!(!generated.contains("skip"));
    assert_eq!(resolved.file("src/lib.rt"), Some(generated.as_str()));
    // Only the synthetic fixture and generated package are executed.
    let cargo = format!(
        "[package]\nname='compare'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nfixture={{path='input'}}\nconverted={{package='{}',path='pairs/{}/rust'}}\n",
        attempt.output.as_ref().unwrap(),
        attempt.output.as_ref().unwrap()
    );
    write(dir, "Cargo.toml", &cargo);
    write(
        dir,
        "src/main.rs",
        r#"fn main() {
        for x in 0..=u8::MAX {
            let expected = if x < 117 { u16::from(x) * 3 } else { 0 };
            assert_eq!(fixture::view::project(x),expected);
            assert_eq!(converted::project(x),expected);
        }
    }"#,
    );
    let output = Command::new(env!("CARGO"))
        .args(["run", "--offline", "--quiet"])
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn qualified_cli_selection_honors_the_selected_modules_proof_discovery() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_crabsden"))
            .current_dir(dir)
            .args([
                "to-rattle",
                ".",
                "--function",
                "crate::view::project",
                "--out",
                "result",
            ])
            .output()
            .unwrap()
    };
    write(dir, "src/anneal/request.json", "{}");
    let rejected = run();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("anneal-discovery"));
    assert!(!dir.join("result").exists());
    fs::remove_file(dir.join("src/anneal/request.json")).unwrap();
    let ok = run();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(report["resolution"]["selected"], "crate::view::project");
    assert_eq!(
        report["input_sha256"],
        report["resolution"]["sources"]["src/lib.rs"]
    );
}

#[test]
fn crate_path_never_binds_a_same_named_function_in_the_child() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    write(dir, "src/lib.rs", "mod view; fn helper() -> u8 { 42 }");
    write(
        dir,
        "src/view.rs",
        "fn helper() -> u8 { 7 } pub fn project() -> u8 { crate::helper() }",
    );
    let file = dir.join("src/view.rs");
    let selected = project::convert(&file, "sample", Some("project"), false, None).unwrap();
    let body = selected.file("src/lib.rt").unwrap();
    assert!(body.contains("42") && !body.contains('7'), "{body}");
    let inspection = project::inspect(&file).unwrap();
    assert_eq!(
        inspection.files[0].resolutions.get("project"),
        selected.report().resolution.as_ref()
    );
    let error = project::convert(&file, "sample", Some("crate::project"), false, None).unwrap_err();
    assert_eq!(error.code, "module-root");
}

#[test]
fn requires_unambiguous_membership_and_a_valid_selector() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    write(
        dir,
        "src/main.rs",
        "mod view; mod api; mod math; fn main() {}",
    );
    let err = project::convert(
        &dir.join("src/view.rs"),
        "test_case",
        Some("project"),
        false,
        None,
    )
    .unwrap_err();
    assert_eq!(err.code, "module-ambiguous");
    for path in ["crate::::project", "crate::view::", "::view::project"] {
        let err = project::convert(dir, "test_case", Some(path), false, None).unwrap_err();
        assert_eq!(err.code, "module-selector");
    }
    let selected =
        project::convert(dir, "test_case", Some("crate::view::project"), false, None).unwrap();
    assert!(selected.report().resolution.is_some());
}

#[test]
fn module_selection_keeps_static_storage_and_block_constant_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    write(
        dir,
        "src/lib.rs",
        r#"
mod data {
    pub const fn base() -> usize { 3 }
    pub static ORIGIN: usize = base();
}
mod app {
    use crate::data::{base, ORIGIN as START};
    const COUNT: usize = 99;
    pub fn pointer(input: usize) -> &'static usize {
        const COUNT: usize = base();
        if let COUNT = input { println!("count {COUNT}"); }
        &START
    }
}"#,
    );
    let package =
        project::convert(dir, "retained", Some("crate::app::pointer"), false, None).unwrap();
    let body = package.file("src/lib.rt").unwrap();
    assert!(body.contains("static ORIGIN"), "{body}");
    assert!(body.contains("&crate::ORIGIN"), "{body}");
    assert!(
        body.contains("const COUNT: usize = crate::base()"),
        "{body}"
    );
    assert!(body.contains("if let COUNT = input"), "{body}");
    assert!(!body.contains("99"), "{body}");
    assert_eq!(
        project::convert(dir, "retained", Some("crate::app::pointer"), true, None)
            .unwrap_err()
            .code,
        "totality-io"
    );
}

#[test]
fn module_selection_rejects_static_mut_visibility_and_binding_conflicts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    for (declaration, parameter, code) in [
        ("pub static mut STATE: u8 = 0;", "x", "unsupported-item"),
        ("static STATE: u8 = 0;", "x", "module-visibility"),
        ("pub static STATE: u8 = 0;", "STATE", "module-collision"),
    ] {
        let input = format!(
            "mod data {{ {declaration} }} mod app {{ fn read({parameter}: u8) -> u8 {{ {parameter} + crate::data::STATE }} }}"
        );
        write(dir, "src/lib.rs", &input);
        let error =
            project::convert(dir, "retained", Some("crate::app::read"), false, None).unwrap_err();
        assert_eq!(error.code, code, "{input}: {error}");
    }
}

#[test]
fn disambiguates_only_the_unbound_prelude_result_type() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fixture(dir);
    let source = r#"
        mod internal {
            pub type Result<T> = ::core::result::Result<T, u8>;
            pub fn read(x:u8) -> Result<u8>{ Ok(x) }
        }
        mod api {
            fn pass<Result>(x: Result) -> Result { x }
            pub fn value(x:u8) -> Result<u8,u8>{ pass(crate::internal::read(x)) }
        }
    "#;
    let convert = |input: &str| {
        write(dir, "src/lib.rs", input);
        project::convert(dir, "retained", Some("crate::api::value"), false, None)
    };
    let package = convert(source).unwrap();
    let text = package.file("src/lib.rt").unwrap().replace(' ', "");
    assert!(text.contains("fnpass<Result>(x:Result)->Result"), "{text}");
    assert!(text.contains("fnread(x:u8)->crate::Result<u8>"), "{text}");
    assert!(
        text.contains("fnvalue(x:u8)->::core::result::Result<u8,u8>"),
        "{text}"
    );
    for bad in [
        format!("extern crate other as core; {source}"),
        source.replace("mod api {", "mod api { use other::Result;"),
        source.replace("mod api {", "mod api { pub type Result<T,E> = (T,E);"),
        source.replace(
            "pass(crate::internal::read(x))",
            "let _ = Result::Ok(0); pass(crate::internal::read(x))",
        ),
    ] {
        assert!(convert(&bad).is_err(), "{bad}");
    }
}
