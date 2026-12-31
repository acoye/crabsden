//! Test harnesses never supply runtime crate dependencies.
use crabsden::crate_target::from_workspace;
use sha2::{Digest, Sha256};
use std::fs;

const MATRIX: &str = r#"load("//bazel:rules.bzl","rattle_binary")
load("@rules_shell//shell:sh_test.bzl","sh_test")
rattle_binary(name="paint.o3",o3=True,whole_program=True,deps=["//ink"])
rattle_binary(name="paint",fallback=False,deps=["//ink"])
rattle_binary(name="paint.baseline",baseline=True,deps=["//ink"])
_SAMPLES = ["paint","//missing/driver",]
sh_test(name="demo",data=_SAMPLES,srcs=["missing.sh"],
        args=["$(rootpath %s)" % sample for sample in _SAMPLES])
"#;

const PAIR: &str = r#"load("//tests:defs.bzl","program_test")
exports_files(["ignored.sh"])
[program_test(name=name, o3=o3, whole_program=o3,
              cc_deps=[], rust_deps=[], status=9, deps=["//ink"])
 for name, o3 in [("paint",False),("paint.o3",True),]]
alias(name="artwork",actual=":paint_image",tags=["manual"])
"#;

const LIB: &str = r#"load("//bazel:rules.bzl","rattle_library")
rattle_library(name="ink")
"#;

fn project(build: &str, library: &str) -> crabsden::Result<serde_json::Value> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (folder, text, file, body) in [
        (
            "studio",
            build,
            "main.rt",
            "fn main() -> u8 { ink::level() }",
        ),
        ("ink", library, "lib.rt", "pub fn level() -> u8 { 9 }"),
    ] {
        let path = root.join(folder);
        fs::create_dir_all(path.join("src")).unwrap();
        fs::write(path.join("BUILD.bazel"), text).unwrap();
        fs::write(path.join("src").join(file), body).unwrap();
    }
    let pkg = from_workspace(&root.join("studio"), root, None)?;
    Ok(serde_json::to_value(pkg.report()).unwrap())
}

#[test]
fn selects_shared_inputs_and_hashes_the_whole_original_declaration() {
    for source in [MATRIX, PAIR] {
        let report = project(source, LIB).unwrap();
        assert_eq!(report["check"]["status"], "rust_compiled");
        assert_eq!(report["workspace"]["paint"]["label"], "//studio:paint");
        assert_eq!(report["workspace"]["ink"]["label"], "//ink:ink");
        assert_eq!(
            report["workspace"]["paint"]["build_sha256"],
            format!("{:x}", Sha256::digest(source))
        );
        assert_eq!(
            report["crate_target"]["direct_dependencies"],
            serde_json::json!(["ink"])
        );
    }
}

#[test]
fn rejects_divergent_variants_and_computed_metadata() {
    for change in [
        MATRIX.replacen("//ink", "//other", 1),
        MATRIX.replace("o3=True", "o3=False"),
        MATRIX.replace("baseline=True", "baseline=True,processor=OTHER"),
        MATRIX.replace("paint.o3", "other.o3"),
        MATRIX.replace("baseline=True", "baseline=True,crate_edition='2021'"),
        MATRIX.replace("baseline=True", "baseline=True,root='src/main.rs'"),
        MATRIX.replace("_SAMPLES =", "sh_test ="),
        MATRIX.replace("//missing/driver", "../shadow"),
        MATRIX.replace("data=_SAMPLES", "data=OTHER"),
        MATRIX.replace("data=_SAMPLES", "data=_SAMPLES + extra()"),
        MATRIX.replace("% sample", "% unrelated"),
        MATRIX.replace("rootpath", "execpath"),
        MATRIX.replace("in _SAMPLES", "in _SAMPLES if flag()"),
        MATRIX.replace("in _SAMPLES", "in inputs()"),
        MATRIX.replace("srcs=[\"missing.sh\"]", "srcs=glob(['*'])"),
        PAIR.replace("actual=\":paint_image\"", "actual=\":other\""),
        PAIR.replace("artwork", "paint_image"),
        PAIR.replace("paint.o3", "unrelated"),
        PAIR.replace("whole_program=o3", "whole_program=True"),
        PAIR.replace("name=name", "name=compute()"),
        PAIR.replace("True),", "False),"),
        PAIR.replace("[\"//ink\"]", "choices(o3)"),
        PAIR.replace("for name, o3", "for name, variant"),
    ] {
        assert_eq!(
            project(&change, LIB).unwrap_err().code,
            "crate-bazel",
            "{change}"
        );
    }
}

#[test]
fn never_drops_a_foreign_link_edge_even_with_local_sources() {
    let foreign = r#"load("@rules_cc//cc:cc_library.bzl","cc_library")
load("//bazel:rules.bzl","rattle_library")
cc_library(name="mix",srcs=["mix.c"])
rattle_library(name="ink",cc_deps=[":mix"])"#;
    assert_eq!(project(PAIR, foreign).unwrap_err().code, "crate-foreign");
    assert_eq!(
        project(&PAIR.replace("rust_deps=[]", "rust_deps=[':native']"), LIB)
            .unwrap_err()
            .code,
        "crate-foreign"
    );
    assert_eq!(
        project(PAIR, &foreign.replace("mix.c", "../mix.c"))
            .unwrap_err()
            .code,
        "crate-bazel"
    );
}
