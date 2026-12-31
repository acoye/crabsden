use crabsden::crate_target::{from_workspace, to_rattle_workspace};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

fn write(base: &Path, path: &str, body: &str) {
    let file = base.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, body).unwrap();
}

fn diamond(root: &Path) {
    write(
        root,
        "Cargo.toml",
        r#"
[workspace]
members = ["tools/view", "part/start", "part/finish", "base"]
resolver = "3"
[workspace.package]
edition = "2024"
"#,
    );
    write(
        root,
        "tools/view/Cargo.toml",
        r#"
[package]
name = "view"
version = "1.0.0"
edition.workspace = true
[dependencies]
start = { path = "../../part/start" }
finish = { path = "../../part/finish" }
"#,
    );
    write(
        root,
        "tools/view/src/main.rs",
        r#"fn main() { println!("{}", finish::read(start::create())); }"#,
    );
    for (name, edition, body) in [
        (
            "start",
            "2024",
            "pub fn create() -> common::Size { common::Size(37) }",
        ),
        (
            "finish",
            "2018",
            "pub fn read(n: common::Size) -> u8 { n.0 }",
        ),
    ] {
        write(
            root,
            &format!("part/{name}/Cargo.toml"),
            &format!(
                "[package]\nname='{name}'\nversion='1.0.0'\nedition='{edition}'\n[dependencies]\ncommon={{ path='../../base' }}\n"
            ),
        );
        write(root, &format!("part/{name}/src/lib.rs"), body);
    }
    write(
        root,
        "base/Cargo.toml",
        "[package]\nname='common'\nversion='1.0.0'\nedition='2021'\n",
    );
    write(root, "base/src/lib.rs", "mod data; pub use data::Size;");
    write(root, "base/src/data.rs", "pub struct Size(pub u8);");
}

fn cli(dir: &Path, args: &[&str], success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(dir)
        .args(args)
        .args(["--out", "generated"])
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{args:?} {output:?}");
    if !success {
        assert!(!dir.join("generated").exists());
    }
    serde_json::from_slice(if success {
        &output.stdout
    } else {
        &output.stderr
    })
    .unwrap()
}

fn run(package: &Path) -> Vec<u8> {
    let lock = fs::read(package.join("Cargo.lock")).unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(package)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", package.join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(fs::read(package.join("Cargo.lock")).unwrap(), lock);
    result.stdout
}

#[test]
fn published_example_round_trips_shared_inheritance_for_every_byte() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/graph");
    let project = to_rattle_workspace(&root.join("reader"), &root, None, true, true).unwrap();
    let graph = project.report().crate_target.as_ref().unwrap();
    let ws = format!(
        "{:x}",
        Sha256::digest(fs::read(root.join("Cargo.toml")).unwrap())
    );
    assert_eq!(graph.workspace_manifest_sha256.as_ref(), Some(&ws));
    for lib in graph.dependencies.values() {
        assert_eq!(lib.workspace_manifest_sha256.as_ref(), Some(&ws));
    }
    assert_eq!(graph.direct_dependencies, ["byte_value", "scale"]);
    assert_eq!(
        graph.dependencies["scale"].direct_dependencies,
        ["byte_value"]
    );
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("graph");
    project.publish(&stage).unwrap();
    let back = from_workspace(&stage, &stage, None).unwrap();
    let cargo = tmp.path().join("cargo");
    back.publish(&cargo).unwrap();
    write(
        &cargo,
        "tests/all.rs",
        r#"
        #[test]
        fn every_byte() {
            for value in 0..=u8::MAX {
                assert_eq!(reader::reading(value), u16::from(value.saturating_add(1)));
            }
        }
    "#,
    );
    let out = Command::new(env!("CARGO"))
        .current_dir(&cargo)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", tmp.path().join("target"))
        .args(["test", "--quiet", "--test", "all", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn cli_preserves_a_mixed_edition_diamond_and_runs_the_restored_program() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let input = dir.join("input");
    diamond(&input);
    let forward = cli(
        dir,
        &[
            "to-rattle",
            "input/tools/view/src/main.rs",
            "--crate",
            "--workspace-root",
            "input",
            "--name",
            "display",
        ],
        true,
    );
    assert_eq!(forward["name"], "display");
    assert_eq!(forward["check"]["status"], "generated");
    let graph = &forward["crate_target"];
    assert_eq!(graph["direct_dependencies"], json!(["finish", "start"]));
    assert_eq!(graph["dependencies"].as_object().unwrap().len(), 3);
    let output = dir.join("generated");
    for (name, path, edition, source) in [
        ("display", "tools/view", "2024", "src/main.rt"),
        ("start", "part/start", "2024", "src/lib.rt"),
        ("finish", "part/finish", "2018", "src/lib.rs"),
        ("common", "base", "2021", "src/lib.rs"),
    ] {
        let (target, folder) = if name == "display" {
            (graph, output.clone())
        } else {
            (&graph["dependencies"][name], output.join("deps").join(name))
        };
        let manifest = fs::read(input.join(path).join("Cargo.toml")).unwrap();
        assert_eq!(
            target["manifest_sha256"],
            format!("{:x}", Sha256::digest(manifest))
        );
        assert_eq!(target["edition"], edition);
        assert!(
            target["round_trip_compiler"]
                .as_str()
                .unwrap()
                .starts_with("rustc ")
        );
        if matches!(name, "start" | "finish") {
            assert_eq!(target["direct_dependencies"], json!(["common"]));
        }
        let build = fs::read_to_string(folder.join("BUILD.bazel")).unwrap();
        assert!(build.contains("//library/std"));
        assert!(folder.join(source).is_file());
        assert!(!folder.join("Cargo.toml").exists());
        for (file, entry) in target["files"].as_object().unwrap() {
            let original = fs::read(input.join(path).join(file)).unwrap();
            assert_eq!(
                entry["input_sha256"],
                format!("{:x}", Sha256::digest(original))
            );
            let projected = output.join(entry["output"].as_str().unwrap());
            assert!(projected.starts_with(&folder) && projected.is_file());
        }
    }
    // Both the package and its children must be relocatable without the
    // original Cargo inputs. Check the shared type crosses both paths.
    let moved = tempfile::tempdir().unwrap();
    let standalone = moved.path().join("stage");
    fs::rename(&output, &standalone).unwrap();
    let rust = from_workspace(&standalone, &standalone, None).unwrap();
    assert_eq!(rust.report().name, "display");
    assert_eq!(
        rust.file("deps/common/src/data.rs"),
        Some("pub struct Size(pub u8);")
    );
    let restored = moved.path().join("restored");
    rust.publish(&restored).unwrap();
    assert_eq!(run(&restored), b"37\n");
}

#[test]
fn total_core_only_chain_keeps_all_proof_goals_when_nested() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, dependency, body) in [
        (
            "front",
            "middle",
            "pub fn value() -> u8 { middle::value() }",
        ),
        ("middle", "leaf", "pub fn value() -> u8 { leaf::value() }"),
        ("leaf", "", "pub fn value() -> u8 { 91 }"),
    ] {
        let mut manifest = format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n");
        if !dependency.is_empty() {
            manifest.push_str(&format!(
                "[dependencies]\n{dependency}={{path='../{dependency}'}}\n"
            ));
        }
        write(dir, &format!("{name}/Cargo.toml"), &manifest);
        write(dir, &format!("{name}/src/lib.rs"), body);
    }
    let candidate =
        to_rattle_workspace(&dir.join("front/Cargo.toml"), dir, None, true, true).unwrap();
    assert_eq!(candidate.report().name, "front");
    assert_eq!(
        serde_json::to_value(candidate.report()).unwrap()["goal"],
        "total"
    );
    let nested = dir.join("nested/project");
    fs::create_dir_all(nested.parent().unwrap()).unwrap();
    candidate.publish(&nested).unwrap();
    for folder in ["", "deps/middle", "deps/leaf"] {
        let package = nested.join(folder);
        let build = fs::read_to_string(package.join("BUILD.bazel")).unwrap();
        assert!(!build.contains("//library/std"));
        assert!(
            fs::read_to_string(package.join("src/lib.rt"))
                .unwrap()
                .contains("#![total]")
        );
        assert!(package.join("proofs/Lib.antt").is_file());
    }
    let rust = from_workspace(&nested.join("src/lib.rt"), dir, None).unwrap();
    let graph = rust.report().crate_target.as_ref().unwrap();
    assert_eq!(graph.direct_dependencies, ["middle"]);
    assert_eq!(graph.dependencies["middle"].direct_dependencies, ["leaf"]);
    assert_eq!(graph.dependencies.len(), 2);

    // The verification route accepts the same graph options and still
    // requires an explicit trusted toolchain. Never run Bazel in this test.
    let error = cli(
        dir,
        &[
            "verify",
            "front",
            "--crate",
            "--workspace-root",
            ".",
            "--total",
            "--core-only",
        ],
        false,
    );
    assert_eq!(error["code"], "usage");
    assert!(error["message"].as_str().unwrap().contains("--rattle-root"));
}

#[test]
fn a_broken_transitive_test_blocks_publication() {
    let tmp = tempfile::tempdir().unwrap();
    diamond(tmp.path());
    write(
        tmp.path(),
        "base/src/data.rs",
        "pub struct Size(pub u8); #[cfg(test)] fn broken() -> u8 { false }",
    );
    let error = cli(
        tmp.path(),
        &[
            "to-rattle",
            "tools/view",
            "--crate",
            "--workspace-root",
            ".",
        ],
        false,
    );
    assert_eq!(error["code"], "rustc-test", "{error}");
    assert!(error["message"].as_str().unwrap().contains("common"));
}

#[test]
fn incompatible_forward_flags_fail_before_publication() {
    let tmp = tempfile::tempdir().unwrap();
    diamond(tmp.path());
    for command in ["to-rattle", "verify"] {
        for extra in [
            &["--edition", "2024"][..],
            &["--function", "main"],
            &["--anneal", "bundle"],
            &["--preserve-anneal"],
            &["--require-anneal"],
            &["--restore-rattle"],
        ] {
            let mut args = vec![command, "tools/view", "--crate", "--workspace-root", "."];
            args.extend(extra);
            assert_eq!(cli(tmp.path(), &args, false)["code"], "usage", "{args:?}");
        }
    }
}
