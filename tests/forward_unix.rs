use crabsden::{forward, project, to_rattle, to_rust};
use std::fs;

#[test]
fn metadata_getters_require_the_import_and_the_right_receiver() {
    for getter in [
        "dev",
        "ino",
        "mode",
        "size",
        "mtime",
        "mtime_nsec",
        "ctime",
        "ctime_nsec",
        "nlink",
        "uid",
        "gid",
        "rdev",
        "blksize",
        "blocks",
        "atime",
        "atime_nsec",
    ] {
        let source = format!(
            "use std::fs::Metadata as Info; use std::os::unix::fs::MetadataExt as _;
             fn read(info: &Info) {{ let _ = info.{getter}(); }}"
        );
        let lowered = forward::lower(&source, Some("read"), false).unwrap();
        assert!(lowered.needs_std && lowered.rust.contains("MetadataExt"));
        assert_eq!(
            forward::annotate(&lowered, None, true).unwrap_err().code,
            "totality-io"
        );
        for bad in [
            source.replace("&Info", "u8"),
            source.replace("MetadataExt", "PermissionsExt"),
            source.replace(&format!("{getter}()"), &format!("{getter}(3)")),
            source.replace(&format!("{getter}()"), &format!("{getter}::<u8>()")),
            source.replace("let _", "let info = false; let _"),
            format!("trait Other {{ fn {getter}(&self); }} {source}"),
        ] {
            assert!(forward::lower(&bad, Some("read"), false).is_err(), "{bad}");
        }
    }
}

#[test]
fn links_and_mode_changes_keep_their_effects_and_imports() {
    for source in [
        "use std::os::unix::fs::symlink as link; fn run(a:&str,b:&str){let _=link(a,b);}",
        "fn run(a:&str,b:&str){ use std::os::unix::fs::symlink; let _=symlink(a,b); }",
        "fn run() { let _=::std::os::unix::fs::symlink(\"target\", \"name\"); }",
        "fn run(p:&mut std::fs::Permissions){use std::os::unix::fs::PermissionsExt as _; p.set_mode(p.mode() & 0o700);}",
        "use std::os::unix::fs::PermissionsExt; type Bits = std::fs::Permissions; fn run() { let _ = <Bits>::from_mode(0o600).mode(); }",
        "use std::os::unix::fs::MetadataExt; fn run(p:&str){let _=std::fs::metadata(p).unwrap().dev();}",
    ] {
        let lowered =
            forward::lower(source, Some("run"), false).unwrap_or_else(|e| panic!("{source} {e:?}"));
        let obligations = lowered.obligations.join(" ");
        assert!(obligations.contains("unconfined filesystem"));
        if source.contains("symlink") {
            assert!(obligations.contains("symbolic link creation"));
        }
        if source.contains("Permissions") {
            assert!(obligations.contains("access mode"));
        }
        assert_eq!(
            forward::lower(source, Some("run"), true).unwrap_err().code,
            "totality-io"
        );
    }
}

#[test]
fn wrong_types_calls_and_shadowed_paths_are_rejected() {
    for source in [
        "fn run(x: &std::fs::Metadata) { x.dev(); }",
        "fn run(x: &std::fs::Permissions) { x.mode(); }",
        "fn run(){let _ = std::fs::Permissions::from_mode(0o600);}",
        "use std::os::unix::fs::PermissionsExt; fn run(x: std::fs::Permissions) { x.from_mode(1); }",
        "use std::os::unix::fs::PermissionsExt; fn run(x: &mut std::fs::Permissions) { x.set_mode(); }",
        "use std::os::unix::fs::PermissionsExt; fn run(x: &mut std::fs::Permissions) { x.set_mode::<u32>(1); }",
        "use std::os::unix::fs::PermissionsExt; fn run() { std::fs::Permissions::from_mode(1,2); }",
        "use std::os::unix::fs::PermissionsExt; fn run() { std::fs::Permissions::from_mode::<u32>(1); }",
        "use std::os::unix::fs::PermissionsExt; fn run(x: &std::fs::Metadata) { x.mode(); }",
        "use std::os::unix::fs::MetadataExt; fn run(x: &std::fs::Permissions) { x.mode(); }",
        "use std::os::unix::fs::MetadataExt; fn run(x: &std::fs::Metadata) { x.birthtime(); }",
        "use std::os::unix::fs::MetadataExt; fn run<T>(x:T){ x.ino(); }",
        "use std::os::unix::fs::MetadataExt; fn run<std>(x: &std::fs::Metadata) { x.dev(); }",
        "use std::os::unix::fs::MetadataExt; fn run(){ std::fs::metadata(\"f\").dev(); }",
        "use std::os::unix::fs::MetadataExt; fn run(){ std::fs::metadata(\"f\",\"g\").unwrap().dev(); }",
        "use std::os::unix::fs::MetadataExt; fn run(p:&std::path::Path){ p.metadata(0).unwrap().dev(); }",
        "use std::os::unix::fs::MetadataExt; fn run(x: &std::fs::Metadata){ x.dev(); x.ino::<u32>(); }",
        "use std::os::unix::fs::PermissionsExt; fn run(x:&std::fs::Metadata){ x.permissions(0).mode(); }",
        "use std::os::unix::fs::PermissionsExt; trait Local { fn from_mode(n:u32)->Self; } fn run(){std::fs::Permissions::from_mode(1);}",
        "fn run(){ std::os::unix::fs::symlink(\"one\"); }",
        "use std::os::unix::fs::symlink as link; fn run(){ (link)(1,2,3); }",
        "fn run(){use std::os::unix::fs::symlink; symlink::<u8,u8>(1,2);}",
        "fn run(){std::os::unix::fs::lchown(\"x\",None,None);}",
        "fn run(){core::os::unix::fs::symlink(\"a\",\"b\");}",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
    }
}

#[test]
fn module_selection_keeps_traits_and_detects_conflicts_before_flattening() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib.rs");
    let source = r#"
        mod api { pub use std::os::unix::fs::PermissionsExt as Modes; }
        mod task {
            use super::api::Modes as _;
            pub fn new() -> std::fs::Permissions { std::fs::Permissions::from_mode(0o640) }
        }"#;
    fs::write(&root, source).unwrap();
    let project = project::convert(&root, "sample", Some("task::new"), false, None).unwrap();
    assert!(
        project
            .file("src/lib.rt")
            .unwrap()
            .contains("PermissionsExt")
    );
    for conflict in [
        "trait Different { fn from_mode(x:u32)->Self; }",
        "use super::Other as _;",
    ] {
        fs::write(
            &root,
            format!(
                "pub trait Other {{ fn from_mode(x:u32)->Self; }} {}",
                source.replace("pub fn new", &format!("{conflict} pub fn new"))
            ),
        )
        .unwrap();
        let err = project::convert(&root, "sample", Some("task::new"), false, None).unwrap_err();
        assert_eq!(err.code, "ambiguous-method", "{err:?}");
    }
    let block = r#"
        mod task {
            trait Other { fn ino(&self) -> u64; }
            pub fn get(x: &std::fs::Metadata) -> u64 {
                use std::os::unix::fs::MetadataExt as _;
                x.ino()
            }
        }"#;
    fs::write(&root, block).unwrap();
    let err = project::convert(&root, "sample", Some("task::get"), false, None).unwrap_err();
    assert_eq!(err.code, "ambiguous-method", "{err:?}");
}

#[cfg(unix)]
#[test]
fn synthetic_round_trip_reads_linked_metadata_and_sets_local_mode_bits() {
    let source = r#"
        use std::fs::{metadata, Permissions as Bits};
        use std::os::unix::fs::{symlink as alias, MetadataExt as Stat, PermissionsExt as _};
        fn run(target: &str, name: &str) -> std::io::Result<(bool,u32)> {
            alias(target, name)?;
            let original = metadata(target)?;
            let linked = metadata(name)?;
            let mut mode = Bits::from_mode(0o777);
            mode.set_mode(mode.mode() & 0o640);
            Ok((original.dev() == linked.dev() && original.ino() == linked.ino(), mode.mode()))
        }"#;
    let rt = to_rattle(source, "sample", Some("run"), false, None).unwrap();
    let rust = to_rust(rt.file("src/lib.rt").unwrap(), "sample").unwrap();
    let mut probe = rust.file("src/lib.rs").unwrap().to_owned();
    probe.push_str(
        r#"
        fn main() {
            std::fs::write("data", b"sample").unwrap();
            assert_eq!(run("data", "alias").unwrap(), (true, 0o640));
            assert_eq!(std::fs::read_link("alias").unwrap(), std::path::Path::new("data"));
            assert!(run("data", "alias").is_err());
        }"#,
    );
    run_probe(probe);
}

#[cfg(unix)]
#[test]
fn unix_argument_bytes_survive_a_renamed_trait_reexport() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lib.rs");
    let source = r#"
        mod api { pub use std::os::unix::ffi::OsStringExt as Bytes; }
        use api::Bytes as _;
        use std::ffi::OsString as Arg;
        pub fn run() -> Arg { Arg::from_vec(vec![0xff, 0, 0x80]) }
    "#;
    fs::write(&root, source).unwrap();
    let rt = project::convert(&root, "sample", Some("run"), false, None).unwrap();
    let input = rt.file("src/lib.rt").unwrap();
    assert!(input.contains("OsStringExt"));
    let rust = to_rust(input, "sample").unwrap();
    let mut probe = rust.file("src/lib.rs").unwrap().to_owned();
    probe.push_str(
        r#"
        fn main() {
            use std::os::unix::ffi::OsStrExt;
            assert_eq!(run().as_bytes(), &[0xff, 0, 0x80]);
        }"#,
    );
    run_probe(probe);

    for bad in [
        source.replace("use api::Bytes as _;", ""),
        source.replace("ffi::OsStringExt", "fs::PermissionsExt"),
        source.replace(
            "pub fn run",
            "trait Other { fn from_vec(bytes: Vec<u8>) -> Self; } pub fn run",
        ),
        source.replace("from_vec(", "from_vec::<u8>("),
        source.replace("from_vec(", "from_vec(0, "),
    ] {
        fs::write(&root, &bad).unwrap();
        assert!(
            project::convert(&root, "sample", Some("run"), false, None).is_err(),
            "{bad}"
        );
    }
}

#[cfg(unix)]
fn run_probe(probe: String) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("probe.rs"), probe).unwrap();
    let output = std::process::Command::new("rustc")
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .args(["--edition=2024", "--forbid=unsafe_code", "probe.rs"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        std::process::Command::new(dir.join("probe"))
            .current_dir(dir)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn directory_map_handles_both_results_before_exposing_entry_paths() {
    let source = r#"
        use std::fs::read_dir as list;
        use std::path::PathBuf;
        fn run(input: &str) -> Vec<PathBuf> {
            list(input).unwrap().map(|item| item.unwrap().path()).collect()
        }
    "#;
    for good in [
        source.to_owned(),
        source.replace(".unwrap()", ".expect(\"disk\")"),
        source.replace(
            "list(input).unwrap().map",
            "let rows = list(input).unwrap(); rows.map",
        ),
        source.replace("list(input)", "std::path::Path::new(input).read_dir()"),
    ] {
        let rt = to_rattle(&good, "listing", Some("run"), false, None)
            .unwrap_or_else(|e| panic!("{good} {e:?}"));
        let rust = to_rust(rt.file("src/lib.rt").unwrap(), "listing").unwrap();
        crabsden::checks::compile(rust).unwrap();
    }
    for bad in [
        source.replace("list(input).unwrap()", "list(input)"),
        source.replace("item.unwrap()", "item"),
        source.replace("item.unwrap()", "item.unwrap(1)"),
        source.replace("item.unwrap()", "item.unwrap::<u8>()"),
        source.replace("item.unwrap()", "item.unwrap().unwrap()"),
        source.replace(".path()", ".path(1)"),
        source.replace("list(input)", "list(input, input)"),
        source.replace("list(input)", "list::<u8>(input)"),
        source.replace("list(input)", "std::path::Path::new(input).read_dir(1)"),
        source.replace("list(input)", "std::fs::metadata(input)"),
        source.replace("list(input)", "let list = |_| None; list(input)"),
        source.replace("fn run(", "fn run(list: fn(&str) -> Option<u8>, "),
        source.replace(
            "list(input).unwrap().map",
            "let rows = list(input).unwrap(); let rows = 1u8; rows.map",
        ),
        source.replace(
            "item.unwrap().path()",
            "{let item = 2; item.unwrap().path()}",
        ),
        source.replace(
            "|item| item.unwrap().path()",
            "|item: std::fs::DirEntry| item.path()",
        ),
        source.replace("|item|", "|item, other|"),
        source.replace(".map(", ".map::<u8, _>("),
        format!("trait Other {{fn map(&self);}} {source}"),
        format!("trait Other {{fn unwrap(&self);}} {source}"),
        format!("trait Other {{fn path(&self);}} {source}"),
        "fn run<T>(items: T) {items.map(|entry| entry.unwrap().path());}".to_owned(),
    ] {
        assert!(forward::lower(&bad, Some("run"), false).is_err(), "{bad}");
    }
}
