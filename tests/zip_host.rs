//! Synthetic projections. Only the opt-in companion test executes a reader.
use crabsden::{package::Package, project};
use std::{fs, path::Path};

const SOURCE: &str = r#"
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use rustix::fs::{open, Mode, OFlags};
use zip::ZipArchive as Container;

#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("bad data: {0}")]
    Message(#[from] serde_json::Error),
    #[error("input error: {0}")]
    Input(#[from] io::Error),
    #[error("container error: {0}")]
    Format(#[from] zip::result::ZipError),
    #[error("limit reached")]
    Full,
}

fn input(path: &Path) -> io::Result<File> {
    Ok(open(path, OFlags::RDONLY | OFlags::NOFOLLOW, Mode::empty())?.into())
}

pub struct Limit { pub left: u64 }
impl Limit {
    fn consume(&mut self, data: impl Read) -> Result<Vec<u8>, Failure> {
        let mut bytes = Vec::new();
        data.take(self.left + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > self.left { return Err(Failure::Full); }
        self.left -= bytes.len() as u64;
        Ok(bytes)
    }
}

fn extract(path: &Path, slot: usize, cap: &mut Limit) -> Result<(Vec<u8>, Vec<u8>, bool, bool, u64, u64, usize), Failure> {
    let mut storage = input(path)?;
    let mut record = Container::new(&mut storage)?;
    let count = record.len();
    let info = record.by_index_raw(slot)?;
    let key = info.name_raw().to_vec();
    let flags = (info.is_symlink(), info.is_dir());
    let expanded = info.size();
    let packed = info.compressed_size();
    drop(info);
    let bytes = cap.consume(record.by_index(slot)?)?;
    drop(record);
    let _final_state = storage.metadata()?;
    Ok((key, bytes, flags.0, flags.1, expanded, packed, count))
}

pub fn fetch(path: &Path, slot: usize, cap: &mut Limit) -> Result<(Vec<u8>, Vec<u8>, bool, bool, u64, u64, usize), Failure> {
    extract(path, slot, cap)
}
"#;

const MANIFEST: &str = r#"
[package]
name = "crabsden_zip"
edition = "2024"
version = "0.1.0"
[dependencies]
zip = { version = "4.6", default-features = false, features = ["deflate"] }
serde_json = "1"
rustix = { version = "1", features = ["fs"] }
thiserror = "2"
png = "0.18"
flate2 = "1"
"#;

fn lock() -> String {
    let mut value = include_str!("../runtime/zip/source-lock.toml")
        .replace(" \"rustix\",", " \"rustix\",\n \"thiserror\",");
    value.push_str(
        r#"
[[package]]
name = "thiserror"
version = "2.0.21"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e"
dependencies = ["thiserror-impl"]
[[package]]
name = "thiserror-impl"
version = "2.0.21"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524"
dependencies = ["proc-macro2", "quote", "syn"]
"#,
    );
    value
}

fn fixture(root: &Path, text: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), text).unwrap();
    fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(root.join("Cargo.lock"), lock()).unwrap();
}

fn convert(root: &Path) -> crabsden::Result<Package> {
    project::convert(root, "image", Some("fetch"), false, None)
}

#[test]
fn composition_covers_both_bridges_and_native_error_positions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root, SOURCE);
    let package = convert(root).unwrap();
    let evidence = package.report().resolution.as_ref().unwrap();
    let host = evidence.zip_host.as_ref().unwrap();
    assert!(evidence.zip_flate2_defaults);
    assert_eq!(host.functions, ["extract".into(), "fetch".into()].into());
    assert!(host.operations.contains("zip::ZipArchive::by_index_raw"));
    assert!(host.operations.contains("zip::ZipArchive::by_index"));
    assert!(host.operations.contains("zip::read::ZipFile::name_raw"));
    assert_eq!(
        host.rust_backend_sha256,
        package.report().artifacts["adapters/zip/src/bridge.rs"]
    );
    assert_eq!(
        evidence
            .filesystem_host
            .as_ref()
            .unwrap()
            .rust_backend_sha256,
        package.report().artifacts["adapters/zip/src/filesystem.rs"]
    );
    assert_eq!(
        evidence.error_parameter.as_ref().unwrap().additional[0].variant,
        "Format"
    );
    assert!(evidence.sources.contains_key(Path::new("Cargo.lock")));
    assert_eq!(
        package.file("adapters/zip/Cargo.lock"),
        Some(include_str!("../runtime/zip/Cargo.lock"))
    );
    assert!(
        package
            .file("adapters/zip/Cargo.lock")
            .unwrap()
            .contains("name = \"zip\"\nversion = \"9.0.5\"")
    );
    assert!(package.file("adapters/rustix/Cargo.toml").is_none());
    assert_eq!(
        project::convert(root, "image", Some("fetch"), true, None)
            .unwrap_err()
            .code,
        "totality-zip"
    );
}

#[test]
fn borrowed_file_reads_without_a_filesystem_host() {
    let temp = tempfile::tempdir().unwrap();
    let source = r#"
        use std::{fs::File, io::Read};
        #[derive(Debug, thiserror::Error)]
        pub enum Fault {
            #[error("zip: {0}")]
            Container(#[from] zip::result::ZipError),
            #[error("read: {0}")]
            Input(#[from] std::io::Error),
        }
        pub fn fetch(reader: &mut File) -> Result<Vec<u8>, Fault> {
            let mut list = zip::ZipArchive::new(reader)?;
            let mut part = list.by_index(0)?;
            let mut bytes = Vec::new();
            part.read_to_end(&mut bytes)?;
            Ok(bytes)
        }
    "#;
    for text in [
        source.to_owned(),
        source.replace("part.read_to_end", "part.take(10).read_to_end"),
    ] {
        fixture(temp.path(), &text);
        // A standalone ZIP reader does not activate flate2 defaults.
        let manifest = MANIFEST
            .lines()
            .filter(|line| !line.starts_with("png =") && !line.starts_with("flate2 ="))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(temp.path().join("Cargo.toml"), manifest).unwrap();
        let baseline = lock()
            .split("[[package]]")
            .filter(|table| !table.contains("name = \"png\""))
            .collect::<Vec<_>>()
            .join("[[package]]")
            .replace(" \"flate2\",\n \"png\",\n", "")
            .replace(" \"crc32fast\",\n \"miniz_oxide 0.9.1\",\n", "");
        fs::write(temp.path().join("Cargo.lock"), baseline).unwrap();
        let package = convert(temp.path()).unwrap();
        let report = package.report().resolution.as_ref().unwrap();
        assert!(report.filesystem_host.is_none());
        assert!(!report.zip_flate2_defaults);
        assert!(
            report
                .zip_host
                .as_ref()
                .unwrap()
                .operations
                .contains("std::io::Read::read_to_end")
        );
        assert!(package.file("adapters/zip/src/filesystem.rs").is_none());
    }
}

#[test]
fn refuses_unproven_archives_and_changed_error_boundaries() {
    let temp = tempfile::tempdir().unwrap();
    for bad in [
        SOURCE.replace("let info =", "let record = other(); let info ="),
        SOURCE.replace("let info =", "let alias = &mut record; let info ="),
        SOURCE.replace(
            "record.by_index_raw(slot)?",
            "record.by_index_raw(slot).unwrap()",
        ),
        SOURCE.replace("record.by_index(slot)?", "(|| record.by_index(slot))()?"),
        SOURCE.replace(
            "record.by_index(slot)?",
            "record.by_index_decrypt(slot, b\"key\")?",
        ),
        SOURCE.replace("let mut record", "let __crabsden_zip = (); let mut record"),
        SOURCE.replace("Container::new", "Container::new::<u8>"),
        SOURCE.replace("Format(#[from]", "Format("),
        SOURCE.replace("let flags =", "let info = unknown(); let flags ="),
        format!("trait Override {{ fn by_index(&self, n:usize); }}\n{SOURCE}"),
        format!("mod zip {{}}\n{SOURCE}"),
    ] {
        fixture(temp.path(), &bad);
        assert!(convert(temp.path()).is_err(), "{bad}");
    }
}

#[test]
fn zip_backend_has_only_the_reviewed_feature_owner() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root, SOURCE);
    // Feature unification can change the backend without adding any
    // dependencies to the pinned zlib-rs package itself.
    let direct =
        format!("{MANIFEST}\nzlib-rs = {{ version = '0.6.8', features = ['ZLIB_DEBUG'] }}\n");
    fs::write(root.join("Cargo.toml"), direct).unwrap();
    let direct_lock = lock().replace(" \"zip\",", " \"zip\",\n \"zlib-rs\",");
    fs::write(root.join("Cargo.lock"), direct_lock).unwrap();
    assert_eq!(convert(root).unwrap_err().code, "zip-host");

    fixture(root, SOURCE);
    let indirect = format!(
        "{}\n[[package]]\nname='other'\nversion='1.0.0'\ndependencies=['zlib-rs 0.6.8']",
        lock()
    );
    fs::write(root.join("Cargo.lock"), indirect).unwrap();
    assert_eq!(convert(root).unwrap_err().code, "zip-host");
}

#[test]
fn rejects_unknown_feature_requesters_and_lock_substitutions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root, SOURCE);
    for bad in [
        MANIFEST.replace("false", "true"),
        MANIFEST.replace("\"deflate\"", "\"bzip2\""),
        MANIFEST.replace(
            "flate2 = \"1\"",
            "flate2 = {version='1', features=['zlib']}",
        ),
        format!("{MANIFEST}\n[features]\nextra=['zip/aes-crypto']"),
        format!("{MANIFEST}\n[dev-dependencies]\nzip='4.6'"),
    ] {
        fs::write(root.join("Cargo.toml"), bad).unwrap();
        assert!(convert(root).is_err());
    }
    fixture(root, SOURCE);
    let original = lock();
    for bad in [
        original.replace("caa8cd6a", "caa8cd6b"),
        original.replace("01a7799f", "01a77990"),
        original.replace("b63fbc4a", "b63fbc4b"),
        original.replace(" \"zlib-rs\",", ""),
        original.replace(" \"zip\",", ""),
        format!(
            "{original}\n[[package]]\nname='other'\nversion='1.0.0'\ndependencies=['zip 4.6.1']"
        ),
    ] {
        assert_ne!(bad, original);
        fs::write(root.join("Cargo.lock"), bad).unwrap();
        assert!(convert(root).is_err());
    }
}

#[test]
#[cfg(unix)]
#[ignore = "requires cached runtime/zip dependencies"]
fn companion_matches_native_bytes_flags_limits_crc_and_error_sources() {
    let temp = tempfile::tempdir().unwrap();
    fixture(temp.path(), SOURCE);
    let out = temp.path().join("out");
    convert(temp.path()).unwrap().publish(&out).unwrap();
    let root = out.join("adapters/zip");
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(root.join("tests/check.rs"), r#"
        use crabsden_zip::{Limit, original::{Failure, fetch}};
        use std::{error::Error, fs, io::{Cursor, Read, Write}, path::Path};
        use zip::{ZipArchive, ZipWriter, CompressionMethod, write::SimpleFileOptions};

        #[test]
        fn compare() {
            let path = Path::new("container.zip");
            let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            let packed = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            writer.start_file("clip", stored).unwrap();
            writer.write_all(b"stored contents").unwrap();
            writer.start_file("compressed", packed).unwrap();
            writer.write_all(&[9; 16384]).unwrap();
            writer.add_directory("empty/", stored).unwrap();
            writer.add_symlink("shortcut", "clip", stored).unwrap();
            let mut data = writer.finish().unwrap().into_inner();
            // A non-UTF8 legacy name differs from the decoded spelling.
            for pos in 0..data.len()-4 {
                if data[pos..pos+4] == *b"clip" && pos >= 4
                    && (pos < 70 || data[pos-46..pos-42] == *b"PK\x01\x02") {
                    data[pos] = 0xff;
                }
            }
            fs::write(path, &data).unwrap();
            let mut archive = ZipArchive::new(Cursor::new(&data)).unwrap();
            let mut budget = Limit { left: 65536 };
            for i in 0..archive.len() {
                let info = archive.by_index_raw(i).unwrap();
                let key = info.name_raw().to_vec();
                if i == 0 { assert_eq!(key[0], 0xff); }
                let meta = (info.is_symlink(), info.is_dir(), info.size(), info.compressed_size());
                drop(info);
                let mut expected = Vec::new();
                archive.by_index(i).unwrap().read_to_end(&mut expected).unwrap();
                let before = budget.left;
                let actual = fetch(path, i, &mut budget).unwrap();
                assert_eq!(actual, (key, expected, meta.0, meta.1, meta.2, meta.3, archive.len()));
                assert_eq!(budget.left, before - meta.2);
            }
            assert!(matches!(fetch(path, 1, &mut Limit { left: 2 }), Err(Failure::Full)));
            let error = fetch(path, 999, &mut budget).unwrap_err();
            assert!(matches!(error, Failure::Format(zip::result::ZipError::FileNotFound)));
            assert!(error.source().unwrap().is::<zip::result::ZipError>());
            let _: Failure = zip::result::ZipError::FileNotFound.into();
            let _: Failure = serde_json::from_slice::<u8>(b"!").unwrap_err().into();
            drop(archive);
            let offset = data.windows(15).position(|v| v == b"stored contents").unwrap();
            data[offset] ^= 1;
            fs::write(path, &data).unwrap();
            let mut native = ZipArchive::new(Cursor::new(&data)).unwrap();
            let expected = native.by_index(0).unwrap().read_to_end(&mut Vec::new()).unwrap_err();
            let left = budget.left;
            let error = fetch(path, 0, &mut budget).unwrap_err();
            assert!(matches!(error, Failure::Input(_)));
            let actual = error.source().unwrap().downcast_ref::<std::io::Error>().unwrap();
            assert_eq!(actual.kind(), expected.kind());
            assert_eq!(actual.to_string(), expected.to_string());
            assert_eq!(budget.left, left);
            fs::write(path, &data[..18]).unwrap();
            let original = ZipArchive::new(Cursor::new(&data[..18])).unwrap_err();
            let error = fetch(path, 0, &mut budget).unwrap_err();
            assert!(matches!(error, Failure::Format(_)));
            assert_eq!(error.source().unwrap().to_string(), original.to_string());
            std::os::unix::fs::symlink(path, "linked").unwrap();
            let error = fetch(Path::new("linked"), 0, &mut budget).unwrap_err();
            assert!(matches!(error, Failure::Input(e) if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error())));
        }
    "#).unwrap();
    let result = std::process::Command::new(env!("CARGO"))
        .args(["test", "--offline", "--locked", "--quiet"])
        .current_dir(&root)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", root.join("target"))
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && log.contains("running 1 test"),
        "{log} {}",
        String::from_utf8_lossy(&result.stderr)
    );
}
