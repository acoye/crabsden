//! Entirely synthetic foreign declarations. No C compiler, build action or
//! foreign object file participates in any test.
use crabsden::crate_target;
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const BUILD: &str = r#"load("@rules_cc//cc:cc_library.bzl", "cc_library")
load("//bazel:rules.bzl", "rattle_library")
cc_library(name = "math", srcs = ["ops.c"])
rattle_library(name = "bits", cc_deps = [":math"])
"#;

const C: &str = r#"// Arithmetic with a second, independent set of binders.
#include <stddef.h>
#include <stdint.h>
uint32_t combine(uint32_t left, uint32_t right) { return left + right; }
uint64_t ratio(uint64_t a, uint64_t b) { return a / b; }
uint64_t keep(uint64_t n) { return n; }
uint32_t final_value(const uint32_t *p, size_t n) { return p[n-1]; }
void flip(uint64_t *a, uint64_t *b) {
    uint64_t tmp = *a;
    *a = *b;
    *b = tmp;
}
"#;

const LIB: &str = r#"#![total]
unsafe extern "C" {
    #[link_name = "combine"]
    pub safe fn add(x: u32, y: u32) -> u32;
    pub safe fn ratio(x: u64, y: u64) -> u64 requires { 0 < y };
    pub safe fn keep(value: u64) -> u64;
    safe fn final_value(data: &[u32]) -> u32 requires { 0 < length data.now };
    pub safe fn flip(left: &mut u64, right: &mut u64);
}
pub fn end_of(values: &[u32]) -> u32
    requires { 0 < length values.now }
{ final_value(values) }
"#;

const CLIENT: &str = r#"unsafe extern "C" {
    #[link_name = "htons"]
    safe fn network(n: u16) -> u16;
}
mod owned {
    #[rust_path = "std::string"]
    unsafe extern "Rust" {
        #[rust_name = "String"] pub type Label;
        #[total] #[rust_name = "String::new"] pub safe fn blank() -> Label;
    }
    unsafe impl Drop for Label {
        #[total] fn drop(&mut self);
    }
}
fn main() -> u8 {
    let (mut a, mut b) = (41, 5);
    bits::flip(&mut a, &mut b);
    if bits::ratio(b,a) == 8 && bits::keep(u64::MAX) == u64::MAX
        && bits::add(1,u32::MAX) == 0 && bits::end_of(&[7,19]) == 19
        && network(0x4152) == 0x4152u16.to_be() && owned::blank().is_empty()
    { 29 } else { 77 }
}
"#;

fn fixture(build: &str, c: &str, source: &str, client: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let bits = dir.path().join("bits");
    let app = dir.path().join("run");
    fs::create_dir_all(bits.join("src")).unwrap();
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(bits.join("BUILD.bazel"), build).unwrap();
    fs::write(bits.join("ops.c"), c).unwrap();
    fs::write(bits.join("src/lib.rt"), source).unwrap();
    fs::write(bits.join("build.rs"), "compile_error!(\"input build\");").unwrap();
    fs::write(
        app.join("BUILD.bazel"),
        "load('//bazel:rules.bzl','rattle_binary')\nrattle_binary(name='run',deps=['//bits'])\n",
    )
    .unwrap();
    fs::write(app.join("src/main.rt"), client).unwrap();
    dir
}

fn convert(dir: &Path) -> crabsden::Result<crabsden::package::Package> {
    crate_target::from_workspace(&dir.join("run"), dir, None)
}

fn digest(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

#[test]
fn emits_safe_rust_binds_foreign_inputs_and_keeps_caller_offsets() {
    let dir = fixture(BUILD, C, LIB, CLIENT);
    let pkg = convert(dir.path()).unwrap();
    let json = serde_json::to_value(pkg.report()).unwrap();
    let foreign = &json["workspace"]["bits"]["foreign"];
    assert_eq!(foreign["c_sources"]["bits/ops.c"], digest(C));
    assert_eq!(foreign["bindings"].as_array().unwrap().len(), 5);
    assert_eq!(foreign["bindings"][0]["symbol"], "combine");
    assert_eq!(foreign["bindings"][0]["name"], "add");
    assert_eq!(json["input_sha256"], digest(CLIENT));
    let main = pkg.report().crate_target.as_ref().unwrap();
    let lib = &main.dependencies["bits"].files["src/lib.rt"];
    assert_eq!(lib.input_sha256, digest(LIB));
    assert!(
        lib.erasures.iter().any(|e| e.kind == "requires"
            && &LIB[e.start..e.end] == "requires { 0 < length values.now }")
    );
    let replaced = lib
        .erasures
        .iter()
        .find(|e| e.kind == "foreign-definition")
        .unwrap();
    assert!(LIB[replaced.start..replaced.end].starts_with("unsafe extern"));
    assert_eq!(pkg.report().erasures, main.files["src/main.rt"].erasures);
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|s| s.contains("nonzero-divisor"))
    );
    assert!(!pkg.file("deps/bits/src/lib.rs").unwrap().contains("unsafe"));
    assert!(!pkg.file("src/main.rs").unwrap().contains("unsafe"));
    let out = dir.path().join("generated");
    pkg.publish(&out).unwrap();
    let target = dir.path().join("isolated");
    let status = Command::new(env!("CARGO"))
        .current_dir(&out)
        .env("CARGO_TARGET_DIR", &target)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .args(["build", "--offline", "--locked", "--quiet"])
        .status()
        .unwrap();
    assert!(status.success());
    let result = Command::new(
        target
            .join("debug/run")
            .with_extension(std::env::consts::EXE_EXTENSION),
    )
    .env_clear()
    .output()
    .unwrap();
    assert_eq!(result.status.code(), Some(29));
    assert!(result.stdout.is_empty() && result.stderr.is_empty());
    assert!(!out.join("ops.c").exists());
    assert!(!out.join("deps/bits/ops.c").exists());
}

#[test]
fn implementation_changes_control_emission_and_evidence() {
    for (op, emitted) in [
        ("-", "wrapping_sub"),
        ("*", "wrapping_mul"),
        ("%", "%"),
        ("^", "^"),
        ("|", "|"),
        ("&", "&"),
    ] {
        let c = C.replace("left + right", &format!("left {op} right"));
        let dir = fixture(BUILD, &c, LIB, CLIENT);
        let pkg = crate_target::from_workspace(&dir.path().join("bits"), dir.path(), None).unwrap();
        assert!(pkg.file("src/lib.rs").unwrap().contains(emitted));
        let report = serde_json::to_value(pkg.report()).unwrap();
        assert_eq!(
            report["workspace"]["bits"]["foreign"]["c_sources"]["bits/ops.c"],
            digest(&c)
        );
    }
}

#[test]
fn refuses_nonlocal_links_unmatched_abis_and_extra_effects() {
    for c in [
        C.replace("left + right", "right - left"),
        C.replace("return a / b", "return a / a"),
        C.replace("n-1", "n"),
        C.replace("uint64_t tmp", "uint32_t tmp"),
        C.replace("*b = tmp", "*a = tmp"),
        C.replace("uint32_t combine", "uint64_t combine"),
        C.replace("#include <stdint.h>", "#include \"local.h\""),
        C.replace("#include <stddef.h>", ""),
        C.replace(
            "// Arithmetic",
            "// splice\\\nuint32_t hidden; // Arithmetic",
        ),
        format!("#define left x\n{C}"),
        format!("{C} uint32_t extra(uint32_t x) {{ return x; }}"),
        format!("{C} uint64_t keep(uint64_t n) {{ return n; }}"),
        C.replace("return n;", "touch(); return n;"),
    ] {
        let dir = fixture(BUILD, &c, LIB, CLIENT);
        assert_eq!(
            convert(dir.path()).unwrap_err().code,
            "crate-foreign",
            "{c}"
        );
    }
    for source in [
        LIB.replace("pub safe fn add", "pub fn add"),
        LIB.replace("pub safe fn keep", "pub unsafe fn keep"),
        LIB.replace("right: &mut", "right: &"),
        LIB.replace("data: &[u32]", "data: &[u64]"),
        LIB.replace("x: u64", "x: u32"),
        LIB.replace("combine", "another"),
        LIB.replace("link_name", "other"),
        format!(
            "mod aliases {{ pub type u32 = u64; }} use aliases::{{*}}; {}",
            LIB.replace("#![total]", "")
        ),
        LIB.replace("unsafe extern", "#[cfg(unix)] unsafe extern"),
        format!("type u32 = u64; {}", LIB.replace("#![total]", "")),
    ] {
        let dir = fixture(BUILD, C, &source, CLIENT);
        assert!(convert(dir.path()).is_err(), "{source}");
    }
    for client in [
        CLIENT.replace("htons", "getenv"),
        CLIENT.replace("String::new", "String::other"),
        CLIENT.replace("fn drop(&mut self);", "fn drop(&mut self) {}"),
        CLIENT.replace("std::string", "other::string"),
        CLIENT.replace("type Label;", "type Label; pub type Extra;"),
    ] {
        let dir = fixture(BUILD, C, LIB, &client);
        assert!(convert(dir.path()).is_err(), "{client}");
    }
    for build in [
        BUILD.replace(":math", ":missing"),
        BUILD.replace(":math", "//other:math"),
        BUILD.replace("ops.c", "../ops.c"),
        BUILD.replace("ops.c", "absent.c"),
        BUILD.replace("math", "ops.c"),
        BUILD.replace("[\":math\"]", "[\":math\",\":math\"]"),
    ] {
        let dir = fixture(&build, C, LIB, CLIENT);
        assert!(convert(dir.path()).is_err());
    }
}

#[test]
fn rejects_competing_c_definitions_in_distinct_dependencies() {
    let dir = fixture(BUILD, C, LIB, CLIENT);
    let copy = dir.path().join("other");
    fs::create_dir_all(copy.join("src")).unwrap();
    fs::write(copy.join("BUILD.bazel"), BUILD.replace("bits", "other")).unwrap();
    fs::write(
        copy.join("ops.c"),
        C.replace("left + right", "left - right"),
    )
    .unwrap();
    fs::write(copy.join("src/lib.rt"), LIB).unwrap();
    fs::write(dir.path().join("run/BUILD.bazel"),
        "load('//bazel:rules.bzl','rattle_binary')\nrattle_binary(name='run',deps=['//bits','//other'])\n").unwrap();
    let error = convert(dir.path()).unwrap_err();
    assert_eq!(error.code, "crate-foreign");
    assert!(error.message.contains("duplicate C definition"));
}

#[cfg(unix)]
#[test]
fn c_files_cannot_follow_even_internal_symlinks() {
    let dir = fixture(BUILD, C, LIB, CLIENT);
    let file = dir.path().join("bits/ops.c");
    fs::rename(&file, dir.path().join("bits/source.c")).unwrap();
    std::os::unix::fs::symlink("source.c", file).unwrap();
    let error = crate_target::from_workspace_with_options(
        &dir.path().join("run"),
        dir.path(),
        None,
        crate_target::WorkspaceOptions { source_links: true },
    )
    .unwrap_err();
    assert_eq!(error.code, "crate-foreign");
}

const HOST_BUILD: &str =
    "load('//bazel:rules.bzl','rattle_library')\nrattle_library(name='bits')\n";
const HOST: &str = r#"
#![total]
unsafe extern "Rattle" { pub safe fn notify(); }
pub fn submit() { notify(); }
pub fn publish() { notify() }
pub mod handles { unsafe extern "Rattle" { pub type Resource; } }
"#;

#[test]
fn isolated_host_requires_real_bindings_and_preserves_opaque_identity() {
    let dir = fixture(HOST_BUILD, "", HOST, "");
    let root = dir.path();
    let pkg = crate_target::from_workspace(&root.join("bits"), root, None).unwrap();
    let evidence = pkg.report().workspace["bits"].foreign.as_ref().unwrap();
    assert_eq!(evidence.original_sha256, digest(HOST));
    assert_eq!(evidence.bindings.len(), 4);
    assert_eq!(evidence.replaced.len(), 4);
    assert_eq!(pkg.report().input_sha256, digest(HOST));
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("CrabsdenHost"))
    );
    let rust = pkg.file("src/lib.rs").unwrap();
    assert!(!rust.contains("unsafe") && !rust.contains("extern"));
    let out = root.join("generated");
    pkg.publish(&out).unwrap();
    fs::create_dir(out.join("tests")).unwrap();
    fs::write(
        out.join("tests/binding.rs"),
        r#"
use std::sync::atomic::{AtomicUsize,Ordering};
static COUNT: AtomicUsize = AtomicUsize::new(0);
struct Local;
struct Alternate;
impl bits::CrabsdenHost for Local {
    type Resource = str;
    fn notify() { COUNT.fetch_add(1,Ordering::Relaxed); }
}
impl bits::CrabsdenHost for Alternate {
    type Resource = u16;
    fn notify() { COUNT.fetch_add(20,Ordering::Relaxed); }
}
#[test]
fn callback_dispatch() {
    let value: &bits::handles::Resource<Local> = "bound";
    let number: bits::handles::Resource<Alternate> = 123;
    assert_eq!(value,"bound");
    assert_eq!(number,123);
    bits::publish::<Local>();
    bits::submit::<Local>();
    bits::notify::<Alternate>();
    assert_eq!(COUNT.load(Ordering::Relaxed),22);
}
"#,
    )
    .unwrap();
    let status = Command::new(env!("CARGO"))
        .current_dir(&out)
        .env("CARGO_TARGET_DIR", root.join("build"))
        .env("RUSTUP_TOOLCHAIN", "stable")
        .args([
            "test",
            "--test",
            "binding",
            "--locked",
            "--offline",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn host_bindings_do_not_authorize_other_foreign_effects_or_unbound_clients() {
    for source in [
        HOST.replace("pub safe fn", "pub fn"),
        HOST.replace("pub safe fn", "pub unsafe fn"),
        HOST.replace("notify(); }\npub fn", "notify(n:u8); }\npub fn"),
        HOST.replace("notify(); }\npub fn", "notify() -> u8; }\npub fn"),
        HOST.replace("pub safe fn", "#[link_name=\"notify\"] pub safe fn"),
        HOST.replace("pub fn submit", "#[cfg(unix)] pub fn submit"),
        HOST.replace("notify() }", "notify(); notify() }"),
        HOST.replace("Resource", "__CrabsdenHost"),
        HOST.replace("submit", "CrabsdenHost"),
        HOST.replace("pub type Resource;", "pub type Resource; pub fn extra();"),
        HOST.replace("Rattle", "Rust"),
        HOST.replace("fn submit()", "fn submit() ensures { True }"),
        format!("{HOST} pub fn read() -> u8 {{ 0 }}"),
    ] {
        let dir = fixture(HOST_BUILD, "", &source, "");
        let root = dir.path();
        assert!(
            crate_target::from_workspace(&root.join("bits"), root, None).is_err(),
            "{source}"
        );
    }
    let dir = fixture(
        HOST_BUILD,
        "",
        HOST,
        "fn main() -> u8 { bits::submit(); 0 }",
    );
    assert!(convert(dir.path()).is_err());
    assert!(crate_target::to_rust(&dir.path().join("bits"), "bits", None).is_err());
}
