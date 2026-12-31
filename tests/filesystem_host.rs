//! Only the synthetic source in this file is built and executed.
#![cfg(unix)]
use crabsden::{package::Package, project};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"
use rustix::fs::{open as acquire, openat, OFlags as Flags, Mode};
use rustix::io::Errno;
use std::fs::File;
use std::io;
use std::ffi::OsStr;
use std::path::Path;
const COMMON: Flags = Flags::RDONLY.union(Flags::NOFOLLOW).union(Flags::CLOEXEC);
fn base(path: &Path) -> io::Result<File> {
    Ok(acquire(path, COMMON | Flags::DIRECTORY, Mode::empty())?.into())
}
fn nested(dir: &File, name: &OsStr, folder: bool) -> io::Result<File> {
    let owned = dir.try_clone()?;
    let mut flags = COMMON | Flags::NONBLOCK;
    if folder { flags |= Flags::DIRECTORY; }
    let file: File = openat(&owned, name, flags, Mode::empty())?.into();
    Ok(file)
}
pub fn lookup(path: &Path, name: &OsStr, folder: bool) -> io::Result<File> {
    let directory = base(path)?;
    nested(&directory, name, folder)
}
pub fn expected() -> i32 { Errno::LOOP.raw_os_error() }
pub fn probe(path: &Path, name: &OsStr, folder: bool) -> (io::Result<File>, i32) {
    (lookup(path, name, folder), expected())
}
"#;
const MANIFEST: &str = include_str!("../runtime/filesystem/Cargo.toml");
const LOCK: &str = include_str!("../runtime/filesystem/Cargo.lock");

fn fixture(root: &Path, source: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(root.join("Cargo.lock"), LOCK).unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
}
fn convert(dir: &Path, f: &str) -> crabsden::Result<Package> {
    project::convert(dir, "converted", Some(f), false, None)
}

#[test]
fn the_host_reaches_direct_callers_and_uses_native_errno() {
    let t = tempfile::tempdir().unwrap();
    fixture(t.path(), SOURCE);
    for f in ["lookup", "expected"] {
        let pkg = convert(t.path(), f).unwrap();
        let evidence = pkg.report().resolution.as_ref().unwrap();
        let host = evidence.filesystem_host.as_ref().unwrap();
        assert_eq!(host.functions.len(), if f == "lookup" { 3 } else { 1 });
        assert!(host.functions.contains(f));
        assert!(host.operations.contains(if f == "lookup" {
            "rustix::fs::openat"
        } else {
            "rustix::io::Errno::LOOP"
        }));
        assert!(evidence.sources.contains_key(Path::new("Cargo.lock")));
        assert!(!pkg.file("src/lib.rt").unwrap().contains("::rustix"));
        assert_eq!(pkg.file("adapters/rustix/Cargo.lock"), Some(LOCK));
        assert_eq!(
            host.rust_backend_sha256,
            format!(
                "{:x}",
                Sha256::digest(pkg.file("adapters/rustix/src/bridge.rs").unwrap())
            )
        );
        assert_eq!(
            project::convert(
                t.path(),
                "converted",
                Some(&format!("crate::{f}")),
                true,
                None
            )
            .unwrap_err()
            .code,
            "totality-filesystem"
        );
    }
}

#[test]
fn altered_packages_features_and_indirect_edges_are_refused() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    for manifest in [
        MANIFEST.replace("\"fs\"", "\"fs\", \"net\""),
        format!("{MANIFEST}\n[features]\nextra=[\"rustix/process\"]"),
        format!("{MANIFEST}\n[patch.crates-io]\nrustix={{path='alternate'}}"),
        format!("{MANIFEST}\n[dev-dependencies]\nother={{package='rustix', version='1'}}"),
    ] {
        fixture(dir, SOURCE);
        fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        assert!(convert(dir, "lookup").is_err());
    }
    for lock in [
        LOCK.replace("1.1.6", "1.1.7"),
        LOCK.replace("0.2.191", "0.2.190"),
        LOCK.replace(" \"rustix\",", ""),
        LOCK.replace(" \"errno\",", ""),
        format!("{LOCK}\n[[package]]\nname='rustix'\nversion='1.0.0'"),
        format!("{LOCK}\n[[package]]\nname='extra'\nversion='1.0.0'\ndependencies=['rustix']"),
        format!(
            "{LOCK}\n[[package]]\nname='extra'\nversion='1.0.0'\ndependencies=['rustix 1.1.6']"
        ),
    ] {
        fixture(dir, SOURCE);
        fs::write(dir.join("Cargo.lock"), lock).unwrap();
        assert!(convert(dir, "lookup").is_err());
    }
}

#[test]
fn reject_effects_hidden_behind_aliases_flags_and_unchecked_conversions() {
    let t = tempfile::tempdir().unwrap();
    for source in [
        SOURCE.replace("Flags::NOFOLLOW", "Flags::CREATE"),
        SOURCE.replace("Mode::empty()", "Mode::all()"),
        SOURCE.replace("acquire(path,", "acquire::<&Path>(path,"),
        SOURCE.replace(")?.into())", ").unwrap().into())"),
        SOURCE.replace(
            "let directory = base(path)?;",
            "let indirect = base; let directory = indirect(path)?;",
        ),
        SOURCE.replace("base(path)?", "(|| base(path))()?"),
        SOURCE.replace("let directory =", "let __crabsden_fs = 2; let directory ="),
        SOURCE.replace("const COMMON", "pub const COMMON"),
        SOURCE.replace(
            "fn base(path: &Path) -> io::Result<File>",
            "fn base(path: &Path) -> Result<File, std::io::Error>",
        ),
        format!("mod rustix {{}} {SOURCE}"),
    ] {
        fixture(t.path(), &source);
        assert!(convert(t.path(), "lookup").is_err(), "{source}");
    }
}

#[test]
fn compare_real_descriptors_flags_and_path_errors() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    fixture(root, SOURCE);
    let out = root.join("output");
    convert(root, "probe").unwrap().publish(&out).unwrap();
    let dir = out.join("adapters/rustix");
    fs::create_dir(dir.join("tests")).unwrap();
    let body = r#"
use std::{fs, ffi::OsStr, os::unix::{ffi::OsStrExt,fs::{symlink,MetadataExt}}};
use crabsden_filesystem::{probe,CrabsdenRustix};
fn inspect(result: std::io::Result<fs::File>) -> Result<(u64,u64,bool),i32> {
    result.map(|f|{
        let metadata = f.metadata().unwrap();
        assert!(rustix::io::fcntl_getfd(&f).unwrap().contains(rustix::io::FdFlags::CLOEXEC));
        assert!(rustix::fs::fcntl_getfl(&f).unwrap().contains(rustix::fs::OFlags::NONBLOCK));
        (metadata.dev(),metadata.ino(),metadata.is_file())
    }).map_err(|e|e.raw_os_error().unwrap())
}
#[test]
fn native() {
    let data=std::env::current_dir().unwrap().join("private-fixture");
    let bytes=OsStr::from_bytes(b"raw-\xff");
    assert!(bytes.to_str().is_none());
    fs::create_dir(&data).unwrap();
    fs::create_dir(data.join("folder")).unwrap();
    // Some filesystems reject ill-formed names. In either case compare
    // native outcomes, and put a real file at the lossy spelling.
    fs::write(data.join("regular"),b"x").unwrap();
    fs::write(data.join(bytes.to_string_lossy().as_ref()),b"lossy").unwrap();
    let raw_created=fs::write(data.join(bytes),b"raw").is_ok();
    symlink("regular",data.join("link")).unwrap();
    symlink(&data,data.join("dirlink")).unwrap();
    for (parent,name,folder,ok) in [
        (&data, OsStr::new("regular"),false,true),(&data,bytes,false,raw_created),
        (&data,OsStr::new("regular"),true,false),
        (&data,OsStr::new("folder"),true,true),
        (&data,OsStr::new("absent"),false,false),
        (&data,OsStr::new("link"),false,false),
        (&data.join("dirlink"),OsStr::new("regular"),false,false),
    ] {
        let (original,expected)=source::probe(parent,name,folder);
        let (translated,code)=probe(parent,name,folder,CrabsdenRustix);
        assert_eq!(code,expected);
        let want=inspect(original);
        let got=inspect(translated);
        assert_eq!(got.is_ok(),ok);
        assert_eq!(got,want);
    }
    assert_eq!(source::expected(),rustix::io::Errno::LOOP.raw_os_error());
}
"#;
    fs::write(
        dir.join("tests/native.rs"),
        format!("mod source {{ {SOURCE} }}\n{body}"),
    )
    .unwrap();
    run_native(&dir, root);
}

fn run_native(dir: &Path, root: &Path) {
    let result = Command::new(env!("CARGO"))
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", root.join("build"))
        .args(["test", "--locked", "--offline", "--quiet"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

const DIRECTORY: &str = r#"
use std::io;
use std::fs::File;
pub fn scan(dir: &File) -> io::Result<Vec<(Vec<u8>, bool)>> {
    use rustix::fs::{Dir as Reader, FileType};
    let mut names = Vec::new();
    for item in Reader::read_from(dir).map_err(io::Error::from)? {
        let entry = item.map_err(io::Error::from)?;
        let name = entry.file_name().to_bytes().to_vec();
        let directory = entry.file_type() == FileType::Directory;
        names.push((name, directory));
    }
    Ok(names)
}
"#;

#[test]
fn check_directory_projection_against_native_iteration() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    fixture(root, DIRECTORY);
    let pkg = convert(root, "scan").unwrap();
    let host = pkg
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .filesystem_host
        .as_ref()
        .unwrap();
    assert!(host.operations.contains("rustix::fs::Dir::read_from"));
    assert!(host.operations.contains("rustix::fs::DirEntry::file_type"));
    assert_eq!(
        host.rust_backend_sha256,
        format!(
            "{:x}",
            Sha256::digest(pkg.file("adapters/rustix/src/bridge.rs").unwrap())
        )
    );
    assert!(!pkg.file("src/lib.rt").unwrap().contains("::rustix"));
    let out = root.join("output");
    pkg.publish(&out).unwrap();
    let dir = out.join("adapters/rustix");
    fs::create_dir(dir.join("tests")).unwrap();
    let body = r#"
use crabsden_filesystem::{CrabsdenRustix, scan};
use std::{ffi::OsStr,fs::{self, File},os::unix::{ffi::OsStrExt,fs::symlink},path::Path};
#[test]
fn entries() {
    let root = Path::new("tree");
    fs::create_dir(root).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    symlink("sub", root.join("link")).unwrap();
    // macOS rejects malformed UTF-8 before a directory entry can exist.
    let bytes: &[u8] = if cfg!(target_os="linux") { b"\xff" } else { "雪".as_bytes() };
    let file = File::create(root.join(OsStr::from_bytes(bytes))).unwrap();
    let dir = File::open(root).unwrap();
    let expected = source::scan(&dir).unwrap();
    let actual = scan(&dir, CrabsdenRustix).unwrap();
    assert_eq!(expected, actual);
    for (name, folder) in [(b".".as_slice(),true),(b"..",true),(b"link",false),(bytes,false)] {
        assert!(actual.contains(&(name.to_vec(),folder)), "{actual:?}");
    }
    let fail = source::scan(&file).unwrap_err();
    assert_eq!(scan(&file,CrabsdenRustix).unwrap_err().raw_os_error(),fail.raw_os_error());
}
"#;
    fs::write(
        dir.join("tests/native.rs"),
        format!("mod source {{ {DIRECTORY} }}\n{body}"),
    )
    .unwrap();
    run_native(&dir, root);
}

#[test]
fn reject_directory_accessors_that_could_dispatch_through_traits() {
    let t = tempfile::tempdir().unwrap();
    let by_value = r#"
pub trait Pretend { fn file_type(self) -> rustix::fs::FileType; }
impl Pretend for rustix::fs::DirEntry {
    fn file_type(self) -> rustix::fs::FileType { rustix::fs::FileType::Directory }
}
"#;
    let names = DIRECTORY.replace("entry.file_type() == FileType::Directory", "false");
    let rename = r#"
trait Rename { fn file_name(self) -> &'static std::ffi::CStr; }
impl<T> Rename for T { fn file_name(self) -> &'static std::ffi::CStr { c"sub" } }
"#;
    for source in [
        format!("{by_value}\n{DIRECTORY}"),
        format!("mod alt {{ {by_value} }} use alt::Pretend as _;\n{DIRECTORY}"),
        format!("use unknown::Inspect as _;\n{DIRECTORY}"),
        format!("{rename}\n{names}"),
        format!("trait Bytes {{ fn to_bytes(self) -> Vec<u8>; }}\n{DIRECTORY}"),
    ] {
        fixture(t.path(), &source);
        assert_eq!(
            convert(t.path(), "scan").unwrap_err().code,
            "filesystem-host"
        );
    }
    let nested = names.replace("let name =", &format!("{rename}\nlet name ="));
    fixture(t.path(), &nested);
    assert!(convert(t.path(), "scan").is_err());
}

#[test]
fn reject_ambiguous_directory_bindings_and_errors() {
    let t = tempfile::tempdir().unwrap();
    for source in [
        DIRECTORY.replace("entry.file_name()", "item.file_name()"),
        DIRECTORY.replace("item.map_err(io::Error::from)?", "item.unwrap()"),
        DIRECTORY.replace(".map_err(io::Error::from)?", "?"),
        DIRECTORY.replace("FileType::Directory", "FileType::Symlink"),
        DIRECTORY.replace("let name =", "let _raw = &entry; let name ="),
        DIRECTORY.replace("let name =", "let _ = format!(\"{entry:?}\"); let name ="),
        DIRECTORY.replace("let name =", "let entry = other; let name ="),
        DIRECTORY.replace("Dir as Reader", "Dir as Reader, FileType as Reader"),
        DIRECTORY.replace("let name =", "let _ = || entry; let name ="),
        format!("mod rustix {{}} {DIRECTORY}"),
    ] {
        fixture(t.path(), &source);
        assert!(convert(t.path(), "scan").is_err(), "{source}");
    }
}
