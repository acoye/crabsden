//! cargo +stable run --locked --example check-runner -- ROOT [--require-all]
//! Compile runner roots and audit private receipts. Never run runner code or Bazel.
use crabsden::{
    crate_target,
    package::{Check, Package},
    project,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const RUNNER: &str = "tests/runner";
const CHECKED: &str = "checked/src/lib.rt";
const HALVES: &str = "halves/src/lib.rt";

// Reviewed literal checked.test_deps = ["//tests/runner/halves"]. Do not
// interpret an edited rule or silently apply this edge to different sources.
const REVIEWED: [(&str, &str); 4] = [
    (
        CHECKED,
        "9830966f99d0d674bb685acd81c0e3b099533bcf270e703fa880feb2685cac48",
    ),
    (
        "checked/BUILD.bazel",
        "2c96ea63bf6855764871fb99d2c6dbbddc2114bea8e351db3bafca6d2a7b219c",
    ),
    (
        HALVES,
        "b418270800a99bcc63d824826935845f3422756e9c5f42bd9e5575b2fb28f411",
    ),
    (
        "halves/BUILD.bazel",
        "d1e7ba7757971cef3c91ab59a5875215ad6c16b71b71e7500fe0f765cc630b29",
    ),
];

#[derive(Default, Serialize)]
struct Report {
    roots: usize,
    standalone: usize,
    restored: usize,
    linked: usize,
    failed: usize,
    files: BTreeMap<PathBuf, Row>,
}

#[derive(Default, Serialize)]
struct Row {
    sha256: String,
    standalone_compiler: Option<String>,
    restored: bool,
    linked_compiler: Option<String>,
    inputs: BTreeMap<PathBuf, String>,
    diagnostics: Vec<String>,
}

fn present(path: &Path, directory: bool) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if (directory && m.is_dir()) || (!directory && m.is_file()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
        _ => Err(format!("unexpected file type or symlink: {}", path.display()).into()),
    }
}

fn scratch() -> io::Result<tempfile::TempDir> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
    }
    #[cfg(not(unix))]
    tempfile::tempdir()
}

fn compiler(package: &Package, digest: &str) -> Result<String> {
    let report = package.report();
    let Check::RustCompiled { compiler } = &report.check else {
        return Err("missing compiler evidence".into());
    };
    if report.input_sha256 != digest {
        return Err("input changed after inventory".into());
    }
    Ok(compiler.clone())
}

fn retry(base: &Path, row: &mut Row) -> Result<String> {
    let stage = scratch()?;
    for folder in ["halves", "halves/src"] {
        present(&base.join(folder), true)?;
    }
    for (path, expected) in REVIEWED {
        let text = project::read_source(&base.join(path))?;
        let digest = format!("{:x}", Sha256::digest(&text));
        row.inputs
            .insert(Path::new(RUNNER).join(path), digest.clone());
        if digest != expected {
            return Err(format!("unreviewed retry input: {path}").into());
        }
        let out = stage.path().join(path);
        fs::create_dir_all(out.parent().unwrap())?;
        fs::write(out, text)?;
    }
    // Link only the bytes checked above, with no second read of the checkout.
    let base = stage.path();
    let deps = BTreeMap::from([("halves".to_string(), base.join(HALVES))]);
    let package = crate_target::with_dependencies(&base.join(CHECKED), "checked", None, &deps)?;
    compiler(&package, &row.sha256)
}

fn check(base: &Path, relative: &Path, row: &mut Row) -> Result<()> {
    let source = base.join(relative);
    let package = match crate_target::preserve_rattle(&source, "migrated", None) {
        Ok(p) => p,
        Err(e) => {
            row.diagnostics.push(e.to_string());
            if relative == Path::new(CHECKED) {
                row.linked_compiler = Some(retry(base, row)?);
            }
            return Ok(());
        }
    };
    row.standalone_compiler = Some(compiler(&package, &row.sha256)?);
    let stage = scratch()?;
    let out = stage.path().join("projection");
    package.publish(&out)?;
    let restored = crate_target::restore_rattle(&out, None, false)?;
    // Compare every retained module and AnTT file to the public restored
    // path. The regenerated BUILD.bazel is deliberately outside this set.
    let folder = relative.parent().unwrap().parent().unwrap();
    for (key, digest) in &package.report().artifacts {
        if let Some(path) = key.strip_prefix("formal/rattle/") {
            let input = folder.join(path);
            let public = restored.file(path).ok_or("missing public source")?;
            if package.file(key) != Some(public)
                || project::read_source(&base.join(&input))? != public
            {
                return Err(format!("changed restored source: {path}").into());
            }
            row.inputs
                .insert(Path::new(RUNNER).join(input), digest.clone());
        }
    }
    if restored.report().input_sha256 != row.sha256
        || !row.inputs.contains_key(&Path::new(RUNNER).join(relative))
    {
        return Err("missing or changed restored root".into());
    }
    row.restored = true;
    Ok(())
}

fn scan(root: &Path) -> Result<Report> {
    let base = root.join(RUNNER);
    for path in [root.to_owned(), root.join("tests"), base.clone()] {
        present(&path, true)?;
    }
    let mut report = Report::default();
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err("symlink in runner inventory".into());
        }
        if !kind.is_dir() || !present(&entry.path().join("src"), true)? {
            continue;
        }
        for name in ["lib.rt", "main.rt"] {
            let relative = PathBuf::from(entry.file_name()).join("src").join(name);
            let source = base.join(&relative);
            if !present(&source, false)? {
                continue;
            }
            let mut digest = Sha256::new();
            io::copy(&mut fs::File::open(&source)?, &mut digest)?;
            let mut row = Row {
                sha256: format!("{:x}", digest.finalize()),
                ..Row::default()
            };
            if let Err(e) = check(&base, &relative, &mut row) {
                row.diagnostics.push(e.to_string());
            }
            report.standalone += usize::from(row.standalone_compiler.is_some());
            report.restored += usize::from(row.restored);
            report.linked += usize::from(row.linked_compiler.is_some());
            report.failed += usize::from(!row.restored && row.linked_compiler.is_none());
            report.files.insert(Path::new(RUNNER).join(relative), row);
        }
    }
    report.roots = report.files.len();
    if report.roots == 0 {
        return Err("no tests/runner roots".into());
    }
    Ok(report)
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let root = args.next().ok_or("expected ROOT")?;
    let require_all = match args.next() {
        None => false,
        Some(a) if a == "--require-all" && args.next().is_none() => true,
        _ => return Err("expected ROOT [--require-all]".into()),
    };
    let report = scan(Path::new(&root))?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    if require_all && report.failed != 0 {
        return Err("unresolved runner roots".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_new_roots_and_refuses_unreviewed_retries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().join(RUNNER);
        for (path, text) in [
            ("new/src/lib.rt", "mod other;"),
            ("new/src/other.rt", "pub fn answer() -> u8 { 42 }"),
            ("new/src/main.rt", "fn main() { panic!(\"must not run\"); }"),
            (CHECKED, "pub fn bad() -> u8 { false }"),
        ] {
            let file = base.join(path);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, text)?;
        }
        let r = scan(dir.path())?;
        assert_eq!(
            (r.roots, r.standalone, r.restored, r.linked, r.failed),
            (3, 2, 2, 0, 1)
        );
        assert_eq!(
            r.files[Path::new("tests/runner/new/src/lib.rt")]
                .inputs
                .len(),
            2
        );
        let failed = &r.files[&Path::new(RUNNER).join(CHECKED)];
        assert!(
            failed
                .diagnostics
                .iter()
                .any(|e| e.contains("unreviewed retry input"))
        );
        Ok(())
    }
    #[cfg(unix)]
    #[test]
    fn refuses_linked_directories() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().join(RUNNER);
        fs::create_dir_all(&base)?;
        std::os::unix::fs::symlink(dir.path(), base.join("alias"))?;
        assert!(scan(dir.path()).is_err());
        Ok(())
    }
}
