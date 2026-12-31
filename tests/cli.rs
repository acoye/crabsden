use crabsden::{checks, to_rattle, to_rust};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[test]
fn crabsden_identifies_itself_and_lists_every_subcommand() {
    let output = |flag: &str| {
        let process = Command::new(env!("CARGO_BIN_EXE_crabsden"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(process.status.success());
        String::from_utf8(process.stdout).unwrap()
    };
    assert_eq!(
        output("--version").trim(),
        concat!("crabsden ", env!("CARGO_PKG_VERSION"))
    );
    let help = output("--help");
    for subcommand in ["inspect", "batch", "to-rattle", "verify", "to-rust"] {
        assert!(help.contains(&format!("crabsden {subcommand} ")));
    }
    let dir = tempfile::tempdir().unwrap();
    let error = run(dir.path(), &["unknown", "."], false);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("crabsden --help")
    );
}

fn help(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn help_describes_each_command_and_rejects_unknown_names() {
    assert_eq!(help(&["help"]), help(&["--help"]));
    for (command, option) in [
        ("inspect", "eligibility"),
        ("batch", "--require-all"),
        ("to-rattle", "--core-only"),
        ("verify", "--rattle-root"),
        ("to-rust", "--workspace-define"),
        ("compare-anneal", "--receipt-sha256"),
        ("recheck-lean", "CRABSDEN_MIR_WP"),
        ("replay-lean", "con-ron"),
    ] {
        let text = help(&["help", command]);
        assert!(text.starts_with(&format!("crabsden {command} ")));
        assert!(text.contains(option), "{command}");
        assert_eq!(text, help(&[command, "--help"]));
    }
    let dir = tempfile::tempdir().unwrap();
    for args in [&["help", "missing"][..], &["help", "batch", "verify"]] {
        assert_eq!(run(dir.path(), args, false)["code"], "usage");
    }
}

#[test]
fn argument_errors_name_the_path_or_reserved_word() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("a.rs"), "pub fn f() -> u8 { 1 }").unwrap();
    for (args, part) in [
        (&["inspect", "absent.rs"][..], "input absent.rs"),
        (
            &["to-rattle", "a.rs", "--out", "o", "--anneal", "absent"],
            "--anneal absent",
        ),
        (
            &["to-rattle", "a.rs", "--out", "absent/o"],
            "the parent of --out absent",
        ),
        (
            &["to-rattle", "a.rs", "--out", "o", "--name", "gen"],
            "gen is reserved",
        ),
    ] {
        let error = run(dir, args, false);
        assert!(error["message"].as_str().unwrap().contains(part), "{error}");
        assert!(!dir.join("o").exists());
    }
}

#[test]
fn deep_syntax_is_a_diagnostic_and_never_aborts_a_batch() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("source")).unwrap();
    fs::write(dir.join("source/good.rs"), "pub fn f() -> u8 { 1 }").unwrap();
    let parens = |n| format!("pub fn f() -> u8 {{ {}1{} }}", "(".repeat(n), ")".repeat(n));
    fs::write(dir.join("shallow.rs"), parens(80)).unwrap();
    assert_eq!(run(dir, &["inspect", "shallow.rs"], true)["eligible"], 1);
    for source in [
        parens(20_000),
        format!("pub fn f() -> bool {{ {}true }}", "!".repeat(20_000)),
    ] {
        fs::write(dir.join("source/deep.rs"), source).unwrap();
        let info = run(dir, &["inspect", "source"], true);
        assert_eq!(info["rejected_files"], 1);
        assert_eq!(info["files"][0]["error"]["code"], "nesting-limit");
        let args = ["to-rattle", "source/deep.rs", "--out", "single"];
        assert_eq!(run(dir, &args, false)["code"], "nesting-limit");
    }
    let report = run(dir, &["batch", "source", "--out", "pairs"], true);
    assert_eq!(report["converted"], 1);
    for source in [
        format!("pub fn f(x: u8) -> u8 {{ x{} }}", ".max(1)".repeat(2_000)),
        format!(
            "pub fn f(x: {}u8{}) {{}}",
            "Option<".repeat(500),
            ">".repeat(500)
        ),
    ] {
        fs::write(dir.join("long.rs"), source).unwrap();
        assert_eq!(run(dir, &["inspect", "long.rs"], true)["functions"], 1);
    }
}

#[test]
fn batch_publishes_only_compiled_pairs_and_explains_every_exclusion() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("source")).unwrap();
    fs::write(
        dir.join("source/one.rs"),
        "fn good()->u8{4} fn bad()->u8{false} unsafe fn skipped(){}",
    )
    .unwrap();
    fs::write(dir.join("source/broken.rs"), "fn f(").unwrap();
    let report = run(dir, &["batch", "source", "--out", "pairs"], true);
    assert_eq!(report["inventory"]["rejected_files"], 1);
    assert_eq!(report["inventory"]["functions"], 3);
    assert_eq!(report["inventory"]["eligible"], 2);
    assert_eq!(report["converted"], 1);
    assert_eq!(report["failed"], 1);
    assert_eq!(report["all_functions_converted"], false);
    assert_eq!(report["attempts"][1]["error"]["code"], "rustc");
    assert!(dir.join("pairs/unit_0001/rattle/src/lib.rt").is_file());
    assert!(dir.join("pairs/unit_0001/rust/src/lib.rs").is_file());
    assert!(!dir.join("pairs/unit_0002").exists());
    let saved: Value =
        serde_json::from_slice(&fs::read(dir.join("pairs/batch.json")).unwrap()).unwrap();
    assert_eq!(saved, report);
    assert_eq!(
        run(dir, &["batch", "source", "--out", "pairs"], false)["code"],
        "output"
    );
}

#[test]
fn strict_batch_withholds_partial_empty_mixed_and_failed_batches() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let args = ["batch", "sources", "--out", "result", "--require-all"];
    fs::create_dir(dir.join("sources")).unwrap();
    let file = dir.join("sources/a.rs");
    for (body, code) in [
        ("", "batch-incomplete"),
        ("fn f(){} unsafe fn g(){}", "batch-incomplete"),
        ("fn f(", "batch-incomplete"),
        ("fn f(){} fn g()->u8{false}", "rustc"),
    ] {
        fs::write(&file, body).unwrap();
        assert_eq!(run(dir, &args, false)["code"], code);
        assert!(!dir.join("result").exists());
    }
    fs::write(&file, "fn f(){} fn g(){}").unwrap();
    fs::write(dir.join("sources/other.rt"), "fn f(){}").unwrap();
    assert_eq!(run(dir, &args, false)["code"], "batch-incomplete");
    let report = run(
        dir,
        &["batch", "sources/a.rs", "--out", "result", "--require-all"],
        true,
    );
    assert_eq!(report["all_functions_converted"], true);
    assert_eq!(report["converted"], 2);
}

fn run(cwd: &Path, args: &[&str], expected: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.success(), expected, "{args:?} {output:?}");
    let bytes = if expected {
        &output.stdout
    } else {
        &output.stderr
    };
    serde_json::from_slice(bytes).unwrap()
}

fn run_cargo(dir: &Path, command: &str) -> i32 {
    let output = Command::new(env!("CARGO"))
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .args([command, "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(output.status.code().is_some(), "{output:?}");
    if output.status.code() == Some(101) {
        panic!("{output:?}")
    }
    output.status.code().unwrap()
}

#[test]
fn round_trip_selection_and_all_octet_values() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("src")).unwrap();
    let path = dir.join("src/lib.rs");
    let source = r#"
const LIMIT:u8=117;
fn scale(x:u8)->u16{ u16::from(x) * 3 }
fn capped(x:u8)->u16{if x<LIMIT{scale(x)}else{0}}
unsafe fn skipped(){}
"#;
    fs::write(&path, source).unwrap();
    fs::write(
        dir.join("build.rs"),
        "compile_error!(\"should never execute\");",
    )
    .unwrap();
    let info = run(dir, &["inspect", "."], true);
    assert_eq!(info["functions"], 3);
    assert_eq!(info["eligible"], 2);
    let summary = run(
        dir,
        &[
            "to-rattle",
            ".",
            "--out",
            "rattle",
            "--function",
            "capped",
            "--total",
        ],
        true,
    );
    assert_eq!(summary["goal"], "total");
    assert_eq!(summary["check"]["status"], "generated");
    let rt = fs::read_to_string(dir.join("rattle/src/lib.rt")).unwrap();
    assert!(!rt.contains("skipped"));
    assert_eq!(rt.matches("#[total]").count(), 2);
    let build = fs::read_to_string(dir.join("rattle/BUILD.bazel")).unwrap();
    assert!(build.contains("proved = True") && build.contains("proves_on_build = True"));
    let reverse = run(dir, &["to-rust", "rattle", "--out", "back"], true);
    assert_eq!(reverse["check"]["status"], "rust_compiled");
    let manifest: Value =
        serde_json::from_slice(&fs::read(dir.join("back/migration.json")).unwrap()).unwrap();
    assert_eq!(reverse, manifest);
    fs::create_dir(dir.join("back/tests")).unwrap();
    fs::write(dir.join("back/tests/all.rs"),
        "#[test] fn exhaustive(){for x in 0..=u8::MAX{assert_eq!(migrated::capped(x),if x>=117{0}else{3*u16::from(x)});}}").unwrap();
    assert_eq!(run_cargo(&dir.join("back"), "test"), 0);
    assert_eq!(fs::read_to_string(path).unwrap(), source);
    assert_eq!(
        run(dir, &["to-rust", "rattle", "--out", "back"], false)["code"],
        "output"
    );
    assert!(dir.join("back/tests/all.rs").is_file());
}

#[test]
fn projects_a_linked_total_main_and_preserves_a_nonzero_exit_code() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("app.rt"),
        r#"use numbers::answer;
#[total]
fn main() -> u8 ensures { result ≡ 12 } {
    let _ = "fn main() is a literal";
    answer()
}"#,
    )
    .unwrap();
    fs::write(
        dir.join("numbers.rt"),
        "#[total] pub fn answer() -> u8 ensures { result ≡ 12 } { 12 }",
    )
    .unwrap();
    let result = run(
        dir,
        &[
            "to-rust",
            "app.rt",
            "--name",
            "numbers",
            "--library",
            "numbers.rt",
            "--out",
            "app",
        ],
        true,
    );
    assert_eq!(result["linked_library"]["functions"][0], "answer");
    assert_eq!(
        result["linked_library"]["erasures"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(run_cargo(&dir.join("app"), "run"), 12);
    assert!(
        fs::read_to_string(dir.join("app/src/main.rs"))
            .unwrap()
            .contains("\"fn main() is a literal\"")
    );
    for input in [
        "fn main()->u8{ main() }",
        "fn __rr_entry(){} fn main()->u8{0}",
    ] {
        assert_eq!(to_rust(input, "demo").unwrap_err().code, "entry-point");
    }
}

#[test]
fn refuses_bad_types_unsafe_inputs_unknown_flags_and_unavailable_verifier() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("type.rt"), "pub fn val()->u8{false}").unwrap();
    fs::write(dir.join("unsafe.rs"), "pub unsafe fn val(){}").unwrap();
    fs::write(dir.join("value.rs"), "pub fn val()->u8{3}").unwrap();
    let cases: &[(&[&str], &str)] = &[
        (
            &[
                "to-rattle",
                "value.rs",
                "--require-anneal",
                "--out",
                "result",
            ],
            "missing-contract",
        ),
        (&["to-rust", "type.rt", "--out", "result"], "rustc"),
        (
            &["to-rattle", "unsafe.rs", "--out", "result"],
            "function-signature",
        ),
        (
            &["to-rattle", "value.rs", "--out", "result", "--use-records"],
            "usage",
        ),
        (
            &["to-rattle", "value.rs", "--out", "result", "--out", "other"],
            "usage",
        ),
        (
            &[
                "verify",
                "value.rs",
                "--out",
                "result",
                "--rattle-root",
                ".",
            ],
            "toolchain",
        ),
        (
            &[
                "to-rattle",
                "value.rs",
                "--out",
                "result",
                "--name",
                "../../tmp",
            ],
            "name",
        ),
        (
            &["to-rust", "type.rt", "--out", "result", "--anneal", "."],
            "usage",
        ),
    ];
    for &(args, code) in cases {
        assert_eq!(run(dir, args, false)["code"], code, "{args:?}");
        assert!(!dir.join("result").exists());
    }
    assert!(to_rattle("const X:u8=3;", "empty", None, true, None).is_err());
    let pkg = to_rattle("pub fn f(){}", "demo", None, false, None).unwrap();
    assert!(
        pkg.file("src/lib.rt")
            .unwrap()
            .contains("#![dialect(Rust)]")
    );
    assert!(checks::compile(pkg).is_err());
}

#[cfg(unix)]
#[test]
fn refuses_links_in_inputs_and_an_existing_destination_even_when_dangling() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("actual.rs"), "pub fn fact()->bool{true}").unwrap();
    symlink("actual.rs", dir.join("link.rs")).unwrap();
    symlink("missing", dir.join("destination")).unwrap();
    run(dir, &["to-rattle", "link.rs", "--out", "none"], false);
    run(
        dir,
        &["to-rattle", "actual.rs", "--out", "destination"],
        false,
    );
    assert!(dir.join("destination").is_symlink());
    assert!(!dir.join("missing").exists());
    assert_eq!(
        run(dir, &["inspect", "."], true)["files"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let pkg = to_rattle("pub fn f(){}", "demo", None, false, None).unwrap();
    assert!(pkg.publish(&dir.join("destination")).is_err());
}
