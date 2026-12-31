use crabsden::crate_target::from_workspace;
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn store(base: &Path, path: &str, body: &str) {
    let path = base.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn library(root: &Path, package: &str, name: &str, deps: &str, body: &str) {
    store(
        root,
        &format!("{package}/BUILD.bazel"),
        &format!(
            "load(\"//bazel:rules.bzl\", \"rattle_library\")\nrattle_library(name='{name}', deps=[{deps}])\n"
        ),
    );
    store(root, &format!("{package}/src/lib.rt"), body);
}

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    library(
        base,
        "shared/units",
        "units",
        "",
        "mod values; pub use values::Size;",
    );
    store(
        base,
        "shared/units/src/values.rt",
        "pub struct Size(pub u8);",
    );
    library(
        base,
        "prepare",
        "prepare",
        "'//shared/units'",
        "pub fn make() -> units::Size { units::Size(42) }",
    );
    library(
        base,
        "take",
        "finish",
        "'//shared/units:units'",
        "pub fn end(size: units::Size) -> u8 { size.0 }",
    );
    store(
        base,
        "tool/BUILD.bazel",
        r#"load("//tests:defs.bzl", "program_test")
program_test(name = "tool", status = 42, deps = ["//prepare", "//take:finish", "//library/std"])"#,
    );
    store(
        base,
        "tool/src/main.rt",
        "fn main() -> u8 { finish::end(prepare::make()) }",
    );
    store(
        base,
        "tool/build.rs",
        "compile_error!(\"must not execute\");",
    );
    store(base, "tool/Cargo.toml", "invalid original manifest");
    store(base, "unused/BUILD.bazel", "unknown_rule()");
    tmp
}

#[test]
fn cli_follows_only_reachable_literal_rules_and_preserves_diamond_identity() {
    let tmp = fixture();
    let dir = tmp.path();
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(dir)
        .args([
            "to-rust",
            "tool/src/main.rt",
            "--crate",
            "--workspace-root",
            ".",
            "--out",
            "result",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["name"], "tool");
    assert_eq!(report["check"]["status"], "rust_compiled");
    assert_eq!(report["workspace"]["finish"]["label"], "//take:finish");
    assert_eq!(report["workspace"]["tool"]["system_crates"][0], "std");
    let graph = &report["crate_target"];
    assert_eq!(graph["dependencies"].as_object().unwrap().len(), 3);
    assert_eq!(
        graph["direct_dependencies"],
        serde_json::json!(["finish", "prepare"])
    );
    assert_eq!(
        graph["dependencies"]["finish"]["direct_dependencies"][0],
        "units"
    );
    assert!(dir.join("result/deps/units/src/values.rs").is_file());
    assert!(!dir.join("result/build.rs").exists());
    let build = Command::new("cargo")
        .current_dir(dir.join("result"))
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .args(["build", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = Command::new(dir.join("target/debug/tool"))
        .status()
        .unwrap();
    assert_eq!(run.code(), Some(42));
}

#[test]
fn records_only_inert_test_data_and_rejects_other_fixture_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let build = r#"load("//tests:defs.bzl", "program_test")
genrule(name="data", outs=["input", "output"], cmd=r"""
unavailable_fixture_builder
# program_test(name="decoy")
""")
program_test(name="tool", input="input", output="output")"#;
    store(dir, "tool/src/main.rt", "fn main() -> u8 { 1 }");
    store(dir, "tool/BUILD.bazel", build);
    let convert = || from_workspace(&dir.join("tool"), dir, None);
    let pkg = convert().unwrap();
    let report = serde_json::to_value(pkg.report()).unwrap();
    assert_eq!(report["check"]["status"], "rust_compiled");
    assert_eq!(
        report["workspace"]["tool"]["omitted_fixtures"],
        serde_json::json!(["input", "output"])
    );
    assert!(
        report["obligations"]
            .to_string()
            .contains("Fixture commands")
    );
    assert!(!report.to_string().contains("unavailable_fixture_builder"));
    for path in ["input", "output", "BUILD.bazel"] {
        assert!(pkg.file(path).is_none());
    }
    for (old, new) in [
        ("input=\"input\"", "input=\"other\""),
        ("\"input\"", "\"../input\""),
        ("\"input\"", "\"lib.rt\""),
        ("\"input\"", "\"BUILD\""),
        ("\"input\"", "\"tool\""),
        ("\"input\"", "\"output\""),
        ("name=\"data\"", "name=\"tool\""),
        ("name=\"data\",", ""),
        ("outs=", "tools=[], outs="),
        ("outs=", "outs=extra + "),
        ("cmd=", "cmd=\"extra\", cmd="),
        ("cmd=r", "cmd="),
        ("unavailable_fixture_builder", "ambiguous\\\""),
        ("\"\"\")", "\"\"\" + extra)"),
    ] {
        store(dir, "tool/BUILD.bazel", &build.replace(old, new));
        assert!(convert().is_err(), "{old} -> {new}");
    }
}

#[test]
fn rejects_bad_edges_and_conflicting_targets() {
    for deps in [
        "'//../escape'",
        "'//shared//units'",
        "'//shared/./units'",
        "'//shared/units:../foo'",
        "'//shared/units:other'",
        "'@vendor//shared/units'",
        "':relative'",
        "'//prepare'",
        "'//missing'",
        "'//shared/units', '//shared/units:units'",
        "'//tool'",
        "select({})",
        "'//library/std', '//library/std:std'",
    ] {
        let tmp = fixture();
        library(
            tmp.path(),
            "prepare",
            "prepare",
            deps,
            "pub fn make() -> u8 { 0 }",
        );
        assert!(
            from_workspace(&tmp.path().join("tool"), tmp.path(), None).is_err(),
            "{deps}"
        );
    }
    let tmp = fixture();
    let base = tmp.path();
    let err = from_workspace(&base.join("tool"), base, Some("units")).unwrap_err();
    assert_eq!(err.code, "crate-workspace");
    store(base, "tool/src/lib.rt", "");
    assert!(from_workspace(&base.join("tool"), base, None).is_err());
    assert!(from_workspace(&base.join("tool"), &base.join("prepare"), None).is_err());
}

#[cfg(unix)]
#[test]
fn refuses_a_link_in_any_workspace_label_component() {
    let tmp = fixture();
    let base = tmp.path();
    fs::rename(base.join("shared"), base.join("real")).unwrap();
    std::os::unix::fs::symlink("real", base.join("shared")).unwrap();
    let err = from_workspace(&base.join("tool"), base, None).unwrap_err();
    assert_eq!(err.code, "io");
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn opt_in_copies_only_direct_in_tree_source_links_and_keeps_logical_lookup() {
    use std::os::unix::fs::symlink;
    let tmp = fixture();
    let dir = tmp.path();
    let logical = "shared/units/src/values.rt";
    let target = "vendor/units/src/types.rt";
    fs::rename(dir.join(logical), dir.join("old.rt")).unwrap();
    store(dir, target, "mod definition; pub use definition::Size;");
    store(
        dir,
        "shared/units/src/values/definition.rt",
        "pub struct Size(pub u8);",
    );
    store(
        dir,
        "vendor/units/src/types/definition.rt",
        "compile_error!(\"wrong lookup base\");",
    );
    symlink("../../../vendor/units/src/types.rt", dir.join(logical)).unwrap();
    assert!(from_workspace(&dir.join("tool"), dir, None).is_err());
    let out = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(dir)
        .args([
            "to-rust",
            "tool",
            "--crate",
            "--workspace-root",
            ".",
            "--workspace-links",
            "--out",
            "published",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        report["workspace"]["units"]["source_links"][logical],
        target
    );
    let projected = dir.join("published/deps/units/src/values.rs");
    assert!(fs::symlink_metadata(&projected).unwrap().is_file());
    assert_eq!(
        fs::read_to_string(projected).unwrap(),
        fs::read_to_string(dir.join(target)).unwrap()
    );
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn dependency_library_links_keep_logical_module_paths_and_require_opt_in() {
    use crabsden::crate_target::{WorkspaceOptions, from_workspace_with_options};
    use std::os::unix::fs::symlink;
    let tmp = fixture();
    let dir = tmp.path();
    let source = dir.join("shared/units/src/lib.rt");
    fs::rename(&source, dir.join("owner.rt")).unwrap();
    store(dir, "values.rt", "compile_error!(\"wrong module base\");");
    let convert = || {
        from_workspace_with_options(
            &dir.join("tool"),
            dir,
            None,
            WorkspaceOptions { source_links: true },
        )
    };
    symlink("owner.rt", dir.join("second.rt")).unwrap();
    fs::copy(dir.join("owner.rt"), dir.join("owner.rs")).unwrap();
    for bad in [
        "../../../second.rt",
        "../../../../owner.rt",
        "../../../owner.rs",
        "../../../missing.rt",
    ] {
        symlink(bad, &source).unwrap();
        assert!(convert().is_err(), "{bad}");
        fs::remove_file(&source).unwrap();
    }
    symlink("../../../owner.rt", &source).unwrap();
    assert!(from_workspace(&dir.join("tool"), dir, None).is_err());
    assert!(
        from_workspace_with_options(&source, dir, None, WorkspaceOptions { source_links: true },)
            .is_err()
    );
    let pkg = convert().unwrap();
    assert_eq!(
        pkg.report().workspace["units"].source_links["shared/units/src/lib.rt"],
        "owner.rt"
    );
    assert!(
        pkg.file("deps/units/src/values.rs")
            .unwrap()
            .contains("Size")
    );
    // A linked declaration must not grant the same privilege to a path override.
    store(
        dir,
        "owner.rt",
        "#[path = \"alt.rt\"] mod values; pub use values::Size;",
    );
    symlink("values.rt", dir.join("shared/units/src/alt.rt")).unwrap();
    assert!(convert().is_err());
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn workspace_links_reject_escapes_chains_directory_traversal_and_aliases() {
    use crabsden::crate_target::{WorkspaceOptions, from_workspace_with_options};
    use std::os::unix::fs::symlink;
    let tmp = fixture();
    let dir = tmp.path();
    let source = dir.join("shared/units/src/values.rt");
    fs::rename(&source, dir.join("dest.rt")).unwrap();
    fs::copy(dir.join("dest.rt"), dir.join("dest.rs")).unwrap();
    symlink("dest.rt", dir.join("next.rt")).unwrap();
    symlink(".", dir.join("via")).unwrap();
    fs::create_dir(dir.join("directory.rt")).unwrap();
    let convert = || {
        from_workspace_with_options(
            &dir.join("tool"),
            dir,
            None,
            WorkspaceOptions { source_links: true },
        )
    };
    for bad in [
        "../../../../dest.rt",
        "../../../next.rt",
        "../../../dest.rs",
        "../../../directory.rt",
        "../../../via/dest.rt",
        "../../../x/../dest.rt",
        "../../../missing.rt",
        "../../../.hidden/dest.rt",
        "values.rt",
        "lib.rt",
        dir.join("dest.rt").to_str().unwrap(),
    ] {
        symlink(bad, &source).unwrap();
        assert!(convert().is_err(), "{bad}");
        fs::remove_file(&source).unwrap();
    }
    symlink("../../../dest.rt", &source).unwrap();
    fs::rename(dir.join("tool/src/main.rt"), dir.join("main.rt")).unwrap();
    symlink("../../main.rt", dir.join("tool/src/main.rt")).unwrap();
    assert!(convert().is_err());
    fs::remove_file(dir.join("tool/src/main.rt")).unwrap();
    fs::rename(dir.join("main.rt"), dir.join("tool/src/main.rt")).unwrap();
    fs::rename(dir.join("tool/BUILD.bazel"), dir.join("real.bazel")).unwrap();
    symlink("../real.bazel", dir.join("tool/BUILD.bazel")).unwrap();
    assert!(convert().is_err());
}

#[test]
fn workspace_links_require_an_explicit_rattle_workspace() {
    let tmp = fixture();
    for args in [
        &["to-rust", "tool", "--crate"][..],
        &["to-rattle", "tool", "--crate", "--workspace-root", "."],
        &["to-rust", "tool", "--workspace-root", "."],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_crabsden"))
            .current_dir(tmp.path())
            .args(args)
            .args(["--workspace-links", "--out", "invalid"])
            .output()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            "usage"
        );
        assert!(!tmp.path().join("invalid").exists());
    }
}

#[test]
fn choices_reject_bad_syntax_unknown_flags_and_non_workspace_calls() {
    let tmp = fixture();
    for (extra, code) in [
        (&["--workspace-define", "tone=warm"][..], "usage"),
        (
            &["--workspace-root", ".", "--workspace-define", "tone="],
            "usage",
        ),
        (
            &[
                "--workspace-root",
                ".",
                "--workspace-define",
                "tone=warm",
                "--workspace-define",
                "tone=cool",
            ],
            "usage",
        ),
        (
            &["--workspace-root", ".", "--workspace-define", "unused=cool"],
            "crate-workspace",
        ),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_crabsden"))
            .current_dir(tmp.path())
            .args(["to-rust", "tool", "--crate"])
            .args(extra)
            .args(["--out", "invalid"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["code"],
            code
        );
        assert!(!tmp.path().join("invalid").exists());
    }
}

#[test]
fn incompatible_options_do_not_publish() {
    let tmp = fixture();
    for extra in [
        &["--dependency", "units=shared/units"][..],
        &["--edition", "2024"],
        &["--preserve-rattle"],
        &["--restore-anneal"],
        &["--emit-anneal", "--function", "main"],
        &["--library", "other"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
            .current_dir(tmp.path())
            .args([
                "to-rust",
                "tool",
                "--crate",
                "--workspace-root",
                ".",
                "--out",
                "result",
            ])
            .args(extra)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stderr).unwrap()["code"],
            "usage"
        );
        assert!(!tmp.path().join("result").exists());
    }
}
