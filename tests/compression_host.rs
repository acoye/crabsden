//! Offline projections must remain usable without loading a codec. The
//! separate integration check runs only this repository's synthetic fixture.
use crabsden::{checks, package::Package, project, to_rust};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = include_str!("compression/src/lib.rs");
const MANIFEST: &str = include_str!("../runtime/compression/Cargo.toml");
const LOCK: &str = include_str!("../runtime/compression/Cargo.lock");

fn fixture(root: &Path, source: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(root.join("Cargo.lock"), LOCK).unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
}
fn convert(root: &Path, f: &str) -> crabsden::Result<Package> {
    project::convert(root, "converted", Some(f), false, None)
}
fn project_rust(pkg: &Package) -> Package {
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(!rt.contains("::flate2"));
    checks::compile(to_rust(rt, "converted").unwrap()).unwrap()
}

#[test]
fn explicit_host_follows_direct_calls_and_requires_lock_evidence() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    fixture(dir, SOURCE);
    for f in ["pack", "gunzip", "unpack"] {
        let pkg = convert(dir, f).unwrap_or_else(|e| panic!("{f}: {e:?}"));
        let evidence = pkg.report().resolution.as_ref().unwrap();
        let host = evidence.compression_host.as_ref().unwrap();
        assert!(host.functions.contains(f));
        assert!(evidence.sources.contains_key(Path::new("Cargo.lock")));
        assert!(host.test_scenario.is_none());
        assert_eq!(host.functions.len(), if f == "pack" { 3 } else { 1 });
        assert_eq!(host.operations.len(), if f == "pack" { 2 } else { 1 });
        assert_eq!(
            host.rust_backend_sha256,
            pkg.report().artifacts["adapters/flate2/src/bridge.rs"]
        );
        project_rust(&pkg);
    }
    assert!(project::convert(dir, "converted", Some("pack"), true, None).is_err());
    for lock in [
        LOCK.replace("1.1.10", "1.1.11"),
        LOCK.replace("6e634e2e", "6e634e2f"),
        LOCK.replace("registry+", "other+"),
    ] {
        fs::write(dir.join("Cargo.lock"), lock).unwrap();
        assert!(convert(dir, "pack").is_err());
    }
    fixture(dir, SOURCE);
    fs::write(
        dir.join("Cargo.toml"),
        MANIFEST.replace(
            "\"=1.1.10\"",
            "{ version = \"=1.1.10\", features = [\"zlib\"] }",
        ),
    )
    .unwrap();
    assert!(convert(dir, "pack").is_err());
}

#[test]
fn refuses_missing_evidence_and_unrepresentable_stream_uses() {
    let t = tempfile::tempdir().unwrap();
    for source in [
        SOURCE.replace("Level::fast()", "Level::new(3)"),
        SOURCE.replace("Writer::new(Vec::new()", "Writer::new::<u8>(Vec::new()"),
        SOURCE.replace("Level::fast()", "Level::fast(3)"),
        SOURCE.replace(
            "let mut enc = Writer::new(Vec::new(), Level::fast());",
            "let make = Writer::new; let mut enc = make(Vec::new(), Level::fast());",
        ),
        SOURCE.replace("gzip(bytes),", "{let f = gzip; f(bytes)},"),
        SOURCE.replace("gzip(bytes),", "(|| gzip(bytes))(),"),
        SOURCE.replace(
            "let mut enc = Writer",
            "let __crabsden_codec = (); let mut enc = Writer",
        ),
        format!("mod flate2 {{}}\n{SOURCE}"),
    ] {
        fixture(t.path(), &source);
        assert!(convert(t.path(), "pack").is_err(), "{source}");
    }
}

#[test]
fn linked_codec_test_keeps_separate_library_and_consumer_members() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let lib = format!(
        r#"
        {SOURCE}
        pub struct Token {{ data: u8 }}
        impl Token {{
            fn new() -> Token {{ Token {{ data: 4 }} }}
            fn finish(&self) -> u8 {{ self.data }}
            pub fn get(&self) -> u8 {{ self.finish() }}
        }}
        pub fn read() -> Token {{ Token::new() }}
    "#
    );
    fixture(root, &lib);
    fs::create_dir(root.join("tests")).unwrap();
    let path = root.join("tests/check.rs");
    let client = r#"
        use crabsden_streams::{pack, read};
        use flate2::{Compression, write::GzEncoder};
        struct Local { data: u8 }
        impl Local {
            fn new() -> Self { Local {data: 4} }
            fn get(&self) -> u8 { self.data }
        }
        #[test]
        fn run() {
            let local = Local::new();
            let a = read();
            assert_eq!(local.get(), a.get());
            let encoder = GzEncoder::new(Vec::new(), Compression::fast());
            let _output = encoder.finish().unwrap();
            assert!(matches!(pack(b"a"), (_, _)));
        }
    "#;
    fs::write(&path, client).unwrap();
    let pkg = convert(&path, "run").unwrap();
    project_rust(&pkg);
    for bad in [
        client.replace("a.get()", "a.finish()"),
        client.replace("a.get()", "a.data"),
        client.replace("let a = read();", "let a = crabsden_streams::Token::new();"),
        client.replace("let _output", "let encoder = read(); let _output"),
    ] {
        fs::write(&path, bad).unwrap();
        assert_eq!(convert(&path, "run").unwrap_err().code, "module-visibility");
    }
}

#[test]
fn selected_stream_test_cannot_silently_discard_harness_conditions() {
    let t = tempfile::tempdir().unwrap();
    let src =
        format!("{SOURCE}\n#[test] fn check() {{ let (a,b) = pack(b\"abc\"); assert_ne!(a,b); }}");
    fixture(t.path(), &src);
    let pkg = convert(t.path(), "check").unwrap();
    let host = pkg
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .compression_host
        .as_ref()
        .unwrap();
    assert_eq!(host.test_scenario.as_deref(), Some("check"));
    assert!(pkg.report().test_harness.is_none());
    project_rust(&pkg);
    for attr in ["#[ignore]", "#[should_panic]", "#[cfg(unix)]"] {
        fixture(
            t.path(),
            &src.replace("#[test]", &format!("#[test] {attr}")),
        );
        assert!(convert(t.path(), "check").is_err());
    }
}

#[test]
#[ignore = "cache the reviewed runtime/compression manifest first with cargo fetch --locked"]
fn real_codec_matches_original_streams_counts_trailing_bytes_and_failures() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    fixture(dir, SOURCE);
    for f in ["pack", "gunzip", "unpack", "observable"] {
        let pkg = convert(dir, f).unwrap();
        let rust = project_rust(&pkg);
        let src = rust.file("src/lib.rs").unwrap();
        assert!(
            pkg.file("adapters/flate2/src/lib.rs")
                .unwrap()
                .starts_with(src)
        );
        pkg.publish(&dir.join(f)).unwrap();
        let root = dir.join(f).join("adapters/flate2");
        fs::create_dir(root.join("tests")).unwrap();
        let case = match f {
            "observable" => {
                r#"
                let good=original::pack(b"payload").0;
                let (mut original, mut converted) = (&good[..], &good[..]);
                let (mut a, mut b)=(Vec::new(),Vec::new());
                let flags = original::observable(&mut original, &mut a);
                assert_eq!(flags, (0, 2, 4));
                assert_eq!(flags, observable(&mut converted, &mut b, CrabsdenFlate2));
                assert!(original.len()<good.len());
                assert_eq!(original,converted);
                assert!(!a.is_empty());
                assert_eq!(a,b);
            "#
            }
            "pack" => {
                r#"
                for input in [vec![], vec![0;65537], (0..=255).collect()] {
                    assert_eq!(original::pack(&input), pack(&input,CrabsdenFlate2));
                }
            "#
            }
            "gunzip" => {
                r#"
                let mut bytes=original::pack(b"payload").0;
                for extra in [b"".as_slice(), b"trailer"] {
                    bytes.extend_from_slice(extra);
                    assert_eq!(original::gunzip(&bytes).unwrap(),gunzip(&bytes,CrabsdenFlate2).unwrap());
                }
                for n in [0,1,7,14] {
                    assert_eq!(original::gunzip(&bytes[..n]).unwrap_err().kind(),gunzip(&bytes[..n],CrabsdenFlate2).unwrap_err().kind());
                }
            "#
            }
            "unpack" => {
                r#"
                let good=original::pack(b"payload").1;
                for input in [&good[..], &good[..4], b"bad"] {
                    for size in [0, 3, 100] {
                        let mut a=vec![0;size];
                        let mut b=a.clone();
                        assert_eq!(original::unpack(input,&mut a), unpack(input,&mut b,CrabsdenFlate2));
                        assert_eq!(a,b);
                    }
                }
            "#
            }
            _ => unreachable!(),
        };
        let comparison = format!(
            "use crabsden_streams::*; mod original {{ {SOURCE} }} #[test] fn compare(){{ {case} }}"
        );
        fs::write(root.join("tests/compare.rs"), comparison).unwrap();
        let result = Command::new(env!("CARGO"))
            .args(["test", "--locked", "--offline", "--quiet"])
            .env("RUSTUP_TOOLCHAIN", "stable")
            // Each projection has the same package name and version.
            // Keep Cargo from reusing another function's build products.
            .env("CARGO_TARGET_DIR", root.join("target"))
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{f}: {} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
#[ignore = "cache the reviewed runtime/compression manifest first with cargo fetch --locked"]
fn companion_registers_the_selected_test_and_propagates_failures() {
    let t = tempfile::tempdir().unwrap();
    for (name, assertion, pass) in [("yes", "assert_ne", true), ("no", "assert_eq", false)] {
        let dir = t.path().join(name);
        fixture(
            &dir,
            &format!(
                "{SOURCE}\n#[test] fn scenario() {{ let (a,b) = pack(b\"test\"); {assertion}!(a,b); }}"
            ),
        );
        let out = dir.join("migrated");
        convert(&dir, "scenario").unwrap().publish(&out).unwrap();
        let result = Command::new(env!("CARGO"))
            .args(["test", "--lib", "--locked", "--offline", "--quiet"])
            .env("RUSTUP_TOOLCHAIN", "stable")
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .current_dir(out.join("adapters/flate2"))
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&result.stdout);
        assert!(log.contains("running 1 test"), "{log}");
        assert_eq!(result.status.success(), pass, "{log}");
        if !pass {
            assert!(
                log.contains("crabsden_codec_test") && log.contains("assertion"),
                "{log}"
            );
        }
    }
}
