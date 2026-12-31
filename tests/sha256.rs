//! The input is a synthetic dependency declaration. Only our own portable
//! fixture and the projected, dependency-free Rust are built and run.
use crabsden::{batch, project};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const MANIFEST: &str = r#"
[package]
name = "portable"
version = "1.0.0"
edition = "2024"
[dependencies]
sha2 = "0.10"
"#;
const SOURCE: &str = r#"
use sha2::{Digest as _, Sha256 as Hash};
struct Frame { raw: [u8; 32] }
pub fn stamp(payload:&[u8], out:&mut [u8]) -> bool {
    let mut streaming = Hash::new();
    for piece in payload.chunks(7) {
        streaming.update(piece);
    }
    out.copy_from_slice(&Hash::digest(payload));
    let direct = Frame { raw: Hash::digest(payload).into() };
    streaming.finalize()[..] == out[..] && direct.raw[..] == out[..]
}
"#;

fn fixture(dir: &Path, manifest: &str, source: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    fs::write(dir.join("Cargo.lock"), include_str!("../Cargo.lock")).unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
}

#[test]
fn generated_digest_runs_without_a_registry_and_matches_rustcrypto() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("input");
    fixture(&input, MANIFEST, SOURCE);
    let projected =
        project::convert(&input, "portable", Some("crate::stamp"), false, None).unwrap();
    let resolution = projected.report().resolution.as_ref().unwrap();
    assert_eq!(
        resolution.sources[Path::new("Cargo.toml")],
        format!("{:x}", Sha256::digest(MANIFEST))
    );
    assert_eq!(
        resolution.sha256_adapter.as_ref().unwrap(),
        &format!(
            "{:x}",
            Sha256::digest(include_bytes!("../src/modules/slice/sha256/runtime.rs"))
        )
    );
    assert!(
        projected
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("sha2 0.10"))
    );
    let out = tmp.path().join("pairs");
    let result = batch::require_all(&input.join("src/lib.rs"), &out, false).unwrap();
    assert_eq!(result.converted, 1);
    let rust = out.join("unit_0001/rust");
    let source = fs::read_to_string(rust.join("src/lib.rs")).unwrap();
    assert_eq!(source.matches("struct __CrabsdenSha256").count(), 1);
    assert!(!source.contains("sha2 ::"));
    assert!(
        !fs::read_to_string(rust.join("Cargo.toml"))
            .unwrap()
            .contains("sha2")
    );
    fs::write(
        rust.join("src/main.rs"),
        r#"
fn main() {
    let input=(0..=u8::MAX).cycle().take(129).collect::<Vec<_>>();
    for n in 0..=129 {
        let mut out=[0u8;32];
        assert!(unit_0001::stamp(&input[..n],&mut out));
        for b in out {print!("{b:02x}");}
        println!();
    }
}
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO"))
        .current_dir(&rust)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", tmp.path().join("target"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = (0..129u8).collect::<Vec<_>>();
    let expected = (0..=129)
        .map(|n| format!("{:x}\n", Sha256::digest(&bytes[..n])))
        .collect::<String>();
    assert_eq!(output.stdout, expected.as_bytes());
}

#[test]
fn digest_bytes_can_flow_into_a_resolved_slice_consumer() {
    let tmp = tempfile::tempdir().unwrap();
    let original = r#"
        use sha2::{Digest, Sha256};
        mod render {
            pub fn encode(input: &[u8]) -> String {
                use std::fmt::Write;
                let mut out = String::new();
                for b in input { write!(out, "{b:02x}").unwrap(); }
                out
            }
        }
        use render::encode as emit;
        pub fn stamp(payload: &[u8]) -> (String, String) {
            let mut state = Sha256::new();
            state.update(payload);
            (emit(&state.finalize()), emit(&Sha256::digest(payload)))
        }
    "#;
    fixture(tmp.path(), MANIFEST, original);
    let pkg = project::convert(tmp.path(), "portable", Some("crate::stamp"), false, None).unwrap();
    let projected = crabsden::to_rust(pkg.file("src/lib.rt").unwrap(), "portable").unwrap();
    let mut source = projected.file("src/lib.rs").unwrap().to_owned();
    source.push_str("fn main(){ for item in [b\"\".as_slice(), b\"abc\", &[255; 129]] { let (a,b) = stamp(item); assert_eq!(a,b); println!(\"{a}\"); } }");
    let input = tmp.path().join("check.rs");
    let output = tmp.path().join("check");
    fs::write(&input, source).unwrap();
    assert!(
        Command::new("rustc")
            .env("RUSTUP_TOOLCHAIN", "stable")
            .args(["--edition=2024", "-Funsafe-code"])
            .arg(input)
            .arg("-o")
            .arg(&output)
            .status()
            .unwrap()
            .success()
    );
    let result = Command::new(output).output().unwrap();
    assert!(result.status.success());
    let expected = [b"".as_slice(), b"abc", &[255; 129]]
        .into_iter()
        .map(|b| format!("{:x}\n", Sha256::digest(b)))
        .collect::<String>();
    assert_eq!(result.stdout, expected.as_bytes());
    for edited in [
        original.replace("input: &[u8]", "input: &[u8;32]"),
        original.replace("input: &[u8]", "input: &mut [u8]"),
        original.replace(
            "fn encode(input: &[u8])",
            "fn encode<T: AsRef<[u8]>>(input: &T)",
        ),
        original.replace("emit(&state.finalize())", "emit(&state)"),
        original.replace(
            "emit(&state.finalize())",
            "{let relay = emit; relay(&state.finalize())}",
        ),
        original.replace("emit(&state.finalize())", "emit(&Sha256::digest(&state))"),
    ] {
        fixture(tmp.path(), MANIFEST, &edited);
        assert!(
            project::convert(tmp.path(), "portable", Some("crate::stamp"), false, None).is_err(),
            "{edited}"
        );
    }
}

#[test]
fn ambiguous_dependencies_unmodeled_apis_and_state_escape_fail_closed() {
    let tmp = tempfile::tempdir().unwrap();
    for source in [
        SOURCE.replace("[u8; 32]", "[u8; 31]"),
        SOURCE.replace("[u8; 32]", "Vec<u8>"),
        SOURCE.replace(
            "Hash::digest(payload).into()",
            "Hash::digest(payload).into::<Vec<u8>>()",
        ),
        SOURCE.replace(
            "let direct =",
            "let unknown = Hash::digest(payload).into(); let direct =",
        ),
        SOURCE.replace(
            "let direct =",
            "let unknown = Hash::digest(payload); let direct =",
        ),
        format!("trait Custom {{ fn into(self) -> [u8;32]; }} {SOURCE}"),
        format!("struct Into; {SOURCE}"),
        SOURCE.replace("Digest as _, ", ""),
        SOURCE.replace("sha2::", "another::"),
        SOURCE.replace("Hash::new()", "Hash::default()"),
        format!("use unknown::Override as _; {SOURCE}"),
        format!("use unknown::Override; {SOURCE}"),
        format!("extern crate other as sha2; {SOURCE}"),
        SOURCE.replace(
            "streaming.finalize()[..] == out[..]",
            "(move || streaming.finalize()[..].len())() == 32",
        ),
        SOURCE.replace("pub fn stamp", "pub async fn stamp"),
        SOURCE.replace("streaming.update(piece);", "std::mem::drop(&streaming);"),
        SOURCE.replace("streaming.update(piece);", "streaming.reset();"),
        SOURCE.replace(
            "streaming.update(piece);",
            "let streaming = 2; let _ = streaming;",
        ),
        SOURCE.replace(
            "streaming.update(piece);",
            "let _ = format!(\"{streaming:?}\");",
        ),
        SOURCE.replace(
            "let mut streaming",
            "let raw=Hash::digest(payload); let mut streaming",
        ),
        SOURCE.replace("let mut streaming", "let _ = Hash::new; let mut streaming"),
        format!("mod sha2 {{}} {SOURCE}"),
        format!("struct __CrabsdenSha256; {SOURCE}"),
        format!("trait Change {{ fn update(&self, x:&[u8]); }} {SOURCE}"),
        format!("struct Sink; impl Sink {{fn write_all<T>(&self,_:&T){{}}}} {SOURCE}"),
    ] {
        fixture(tmp.path(), MANIFEST, &source);
        assert!(
            project::convert(tmp.path(), "portable", Some("crate::stamp"), false, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn module_imports_do_not_mask_unknown_extension_traits() {
    let tmp = tempfile::tempdir().unwrap();
    for (import, allowed) in [("std::fs", true), ("other::Override", false)] {
        let source = format!("use {import} as alias; mod nested {{ use super::alias; {SOURCE} }}");
        fixture(tmp.path(), MANIFEST, &source);
        assert_eq!(
            project::convert(
                tmp.path(),
                "portable",
                Some("crate::nested::stamp"),
                false,
                None
            )
            .is_ok(),
            allowed
        );
    }
}

#[test]
fn requires_a_direct_dependency_and_does_not_upgrade_to_totality() {
    let dir = tempfile::tempdir().unwrap();
    for manifest in [
        MANIFEST.replace("0.10", "0.11"),
        MANIFEST.replace("2024", "2015"),
        MANIFEST.replace("sha2 = \"0.10\"", "sha2 = { path = \"other\" }"),
        format!("{MANIFEST}\n[patch.crates-io]\nsha2 = {{path='other'}}"),
        format!("{MANIFEST}\n[dev-dependencies]\nsha2 = '0.10'"),
        format!("{MANIFEST}\n[workspace]"),
    ] {
        fixture(dir.path(), &manifest, SOURCE);
        assert!(
            project::convert(dir.path(), "portable", Some("crate::stamp"), false, None).is_err()
        );
    }
    fixture(dir.path(), MANIFEST, SOURCE);
    assert_eq!(
        project::convert(dir.path(), "portable", Some("crate::stamp"), true, None)
            .unwrap_err()
            .code,
        "digest-contract"
    );
    fs::write(
        dir.path().join("Cargo.lock"),
        include_str!("../Cargo.lock").replace("0.10.9", "0.10.8"),
    )
    .unwrap();
    assert!(project::convert(dir.path(), "portable", Some("crate::stamp"), false, None).is_err());
    fixture(dir.path(), MANIFEST, SOURCE);
    fs::create_dir(dir.path().join(".cargo")).unwrap();
    fs::write(
        dir.path().join(".cargo/config.toml"),
        "[patch.crates-io]\nsha2 = {path='alt'}",
    )
    .unwrap();
    assert!(project::convert(dir.path(), "portable", Some("crate::stamp"), false, None).is_err());
}
