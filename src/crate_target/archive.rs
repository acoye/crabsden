//! Optional retention of authored Rattle sources and AnTT material. The
//! archive is evidence for review and does not change the compiler verdict.
use crate::{
    Diagnostic, Result,
    anneal::{self, Export, FormalEvidence},
    package::Package,
    tree::{self, Language},
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_FILE: usize = 8 * 1024 * 1024;
const MAX_BYTES: usize = 32 * 1024 * 1024;

fn invalid(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("rattle-archive", message)
}

fn limit() -> Diagnostic {
    invalid("Rattle source archive exceeded its size, entry or depth limit")
}

fn portable<'a>(paths: impl Iterator<Item = &'a str>) -> Result<()> {
    anneal::validate_set(paths).map_err(|_| invalid("invalid or conflicting Rattle archive paths"))
}

fn charge(text: &str, remaining: &mut usize) -> Result<()> {
    if text.len() > MAX_FILE {
        return Err(limit());
    }
    *remaining = remaining.checked_sub(text.len()).ok_or_else(limit)?;
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err(invalid(
            "unexpected control character in Rattle source material",
        ));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod scan {
    use super::*;
    use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, open, openat, statat};
    use rustix::io::Errno;
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::OwnedFd;

    const MAX_ENTRIES: usize = 4096;
    const MAX_DEPTH: usize = 32;

    fn error(error: Errno) -> Diagnostic {
        invalid(format!("cannot inspect the Rattle proof tree: {error}"))
    }

    fn flags() -> OFlags {
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK
    }

    pub(super) struct Scan {
        files: BTreeMap<String, String>,
        pub(super) entries: usize,
        pub(super) bytes: usize,
    }

    impl Scan {
        pub(super) fn new() -> Self {
            Self {
                files: BTreeMap::new(),
                entries: MAX_ENTRIES,
                bytes: MAX_BYTES,
            }
        }

        pub(super) fn collect(self, base: &Path) -> Result<BTreeMap<String, String>> {
            let directory = flags() | OFlags::DIRECTORY;
            let root =
                open(base.components().as_path(), directory, Mode::empty()).map_err(error)?;
            self.collect_from(root)
        }

        pub(super) fn collect_from(mut self, root: OwnedFd) -> Result<BTreeMap<String, String>> {
            let directory = flags() | OFlags::DIRECTORY;
            for name in ["specs", "lemmas", "proofs"] {
                match openat(&root, name, directory, Mode::empty()) {
                    Ok(dir) => self.walk(dir, name, 1)?,
                    Err(Errno::NOENT) => continue,
                    Err(err) => return Err(error(err)),
                }
            }
            portable(self.files.keys().map(String::as_str))?;
            Ok(self.files)
        }

        // Every lookup is relative to the open directory being enumerated.
        // Never reconstruct a filesystem path from a directory entry.
        fn walk(&mut self, dir: OwnedFd, prefix: &str, depth: usize) -> Result<()> {
            if depth > MAX_DEPTH {
                return Err(limit());
            }
            for entry in Dir::read_from(&dir).map_err(error)? {
                let entry = entry.map_err(error)?;
                let name = entry
                    .file_name()
                    .to_str()
                    .map_err(|_| invalid("non-UTF-8 proof path"))?;
                if matches!(name, "." | "..") {
                    continue;
                }
                self.entries = self.entries.checked_sub(1).ok_or_else(limit)?;
                let path = format!("{prefix}/{name}");
                portable(std::iter::once(path.as_str()))?;
                let stat = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(error)?;
                match FileType::from_raw_mode(stat.st_mode) {
                    FileType::Directory => {
                        let child = openat(&dir, name, flags() | OFlags::DIRECTORY, Mode::empty())
                            .map_err(error)?;
                        self.walk(child, &path, depth + 1)?;
                    }
                    FileType::RegularFile if name.ends_with(".antt") => {
                        let file = openat(&dir, name, flags(), Mode::empty()).map_err(error)?;
                        self.source(path, file.into())?;
                    }
                    FileType::RegularFile => {}
                    _ => return Err(invalid("refusing a linked or special proof tree entry")),
                }
            }
            Ok(())
        }

        fn source(&mut self, path: String, file: File) -> Result<()> {
            let meta = file.metadata().map_err(crate::package::io)?;
            if !meta.is_file() {
                return Err(invalid("expected an ordinary AnTT source file"));
            }
            let bound = MAX_FILE.min(self.bytes) as u64;
            if meta.len() > bound {
                return Err(limit());
            }
            let mut text = String::new();
            file.take(bound + 1)
                .read_to_string(&mut text)
                .map_err(crate::package::io)?;
            charge(&text, &mut self.bytes)?;
            if self.files.insert(path, text).is_some() {
                return Err(invalid("duplicate AnTT source path"));
            }
            Ok(())
        }
    }
}

/// Read only AnTT source trees. Never follow BUILD declarations or load a
/// dependency, including when restoring an earlier archive.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn antt(base: &Path) -> Result<BTreeMap<String, String>> {
    scan::Scan::new().collect(base)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn retained(base: &Path) -> Result<BTreeMap<String, String>> {
    let root = anneal::open(base, "formal/rattle")
        .map_err(crate::package::io)?
        .ok_or_else(|| invalid("missing proof source directory"))?;
    if !root.metadata().map_err(crate::package::io)?.is_dir() {
        return Err(invalid("invalid archive directory"));
    }
    scan::Scan::new().collect_from(root.into())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn retained(base: &Path) -> Result<BTreeMap<String, String>> {
    antt(base)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn antt(_: &Path) -> Result<BTreeMap<String, String>> {
    Err(invalid(
        "pinned proof tree traversal requires Linux or macOS",
    ))
}

pub(super) fn preserve(
    base: &Path,
    sources: &BTreeMap<PathBuf, String>,
    package: &mut Package,
) -> Result<()> {
    if package.report.formal.is_some() {
        return Err(invalid("the package already has formal evidence"));
    }
    let mut files = antt(base)?;
    let mut remaining = MAX_BYTES;
    for (path, text) in sources {
        let path = path
            .to_str()
            .filter(|path| tree::valid_path(path, Language::Rattle))
            .ok_or_else(|| invalid("invalid archived source path"))?;
        charge(text, &mut remaining)?;
        files.insert(path.to_owned(), text.clone());
    }
    // Validate the entire destination namespace before changing the package.
    let archive: Vec<_> = files
        .into_iter()
        .map(|(path, text)| (format!("formal/rattle/{path}"), text))
        .collect();
    portable(
        package
            .report
            .artifacts
            .keys()
            .map(String::as_str)
            .chain(archive.iter().map(|(path, _)| path.as_str())),
    )?;
    for (path, text) in archive {
        package.add(&path, text);
    }
    package.report.formal = Some(FormalEvidence {
        selected_unit: None,
        selected_units: vec![],
        mode: Export::PreserveRattle,
        status: "retained_only",
        logic: None,
        source_proof_sha256: None,
        original_colocated_rust_matches: None,
        spec_sha256: None,
    });
    package.report.obligations.push(
        "formal/rattle contains the declared module sources and all .antt files under specs, lemmas and proofs. Build files, external dependencies and other inputs are omitted. Restore the build environment and recheck the original proofs before relying on them. Rust does not enforce erased contracts.".into()
    );
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use crate::package::{Check, Goal, digest};
    use std::{fs, os::unix::fs::symlink};
    use tempfile::TempDir;

    fn fixture(files: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in files {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        dir
    }

    fn sources() -> BTreeMap<PathBuf, String> {
        BTreeMap::from([
            ("src/lib.rt".into(), "mod child;\r\n".into()),
            ("src/child.rs".into(), "pub fn f() {}\n".into()),
        ])
    }

    #[test]
    fn keeps_only_the_projection_inputs_and_all_antt_without_reopening_code() {
        let proof = [
            ("specs/Lib.antt", "module Lib\r\n"),
            ("specs/A/B.antt", "⊤\n"),
            ("lemmas/X.antt", "lemma"),
            ("proofs/other/path/Y.antt", "proof"),
        ];
        let dir = fixture(&proof);
        for name in [
            "src/lib.rt",
            "src/extra.rt",
            "BUILD.bazel",
            "extra.antt",
            "proofs/build.rs",
        ] {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, [0xff]).unwrap();
        }
        let mut package = Package::new("example", Goal::Rust, "").unwrap();
        package.add("src/lib.rs", "rust".into());
        let inputs = sources();
        preserve(dir.path(), &inputs, &mut package).unwrap();
        for (path, body) in proof.into_iter().chain(
            inputs
                .iter()
                .map(|(p, s)| (p.to_str().unwrap(), s.as_str())),
        ) {
            let key = format!("formal/rattle/{path}");
            assert_eq!(package.file(&key), Some(body));
            assert_eq!(package.report.artifacts[&key], digest(body));
        }
        assert_eq!(package.report.artifacts.len(), 7);
        assert!(matches!(package.report.check, Check::Generated));
        assert_eq!(
            package.report.formal.as_ref().unwrap().status,
            "retained_only"
        );
        assert_eq!(package.report.obligations.len(), 1);
    }

    #[test]
    fn rejects_invalid_or_conflicting_paths_without_partial_changes() {
        let dir = fixture(&[("proofs/A.antt", "ok")]);
        let mut package = Package::new("example", Goal::Rust, "").unwrap();
        package.add("formal/rattle/Proofs/a.antt", "original".into());
        assert!(preserve(dir.path(), &sources(), &mut package).is_err());
        assert_eq!(package.report.artifacts.len(), 1);
        assert_eq!(
            package.file("formal/rattle/Proofs/a.antt"),
            Some("original")
        );
        assert!(package.report.formal.is_none());
        assert!(package.report.obligations.is_empty());
        for path in [
            "../escape.rs",
            "BUILD.bazel",
            "src/ignored.txt",
            "src/CON.rs",
        ] {
            let mut fresh = Package::new("example", Goal::Rust, "").unwrap();
            let files = BTreeMap::from([(PathBuf::from(path), String::new())]);
            assert!(preserve(dir.path(), &files, &mut fresh).is_err());
            assert!(fresh.report.artifacts.is_empty());
        }
        for path in ["specs/NUL.antt", "lemmas/a b.antt", "proofs/aux/ok.antt"] {
            assert!(antt(fixture(&[(path, "x")]).path()).is_err());
        }
    }

    #[test]
    fn never_follows_an_archive_link_or_opens_a_special_file() {
        use std::process::Command;
        let outside = fixture(&[("private.antt", "outside")]);
        for path in [
            "specs",
            "proofs/nested",
            "lemmas/A/link.antt",
            "proofs/link.txt",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let link = dir.path().join(path);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(outside.path(), link).unwrap();
            assert!(antt(dir.path()).is_err(), "{path}");
        }
        let dir = fixture(&[("proofs/Lib.antt", "x")]);
        symlink(outside.path(), dir.path().join("alias")).unwrap();
        assert!(antt(&dir.path().join("alias")).is_err());
        assert!(
            Command::new("mkfifo")
                .arg(dir.path().join("proofs/fifo.antt"))
                .status()
                .unwrap()
                .success()
        );
        assert!(antt(dir.path()).is_err());
    }

    #[test]
    fn invalid_text_and_limits_stop_the_entire_scan() {
        let dir = fixture(&[
            ("proofs/A.antt", "abc"),
            ("lemmas/B.antt", "def"),
            ("specs/unrelated.txt", "x"),
        ]);
        let mut scan = scan::Scan::new();
        scan.entries = 2;
        assert!(scan.collect(dir.path()).is_err());
        let mut scan = scan::Scan::new();
        scan.bytes = 5;
        assert!(scan.collect(dir.path()).is_err());
        let file = dir.path().join("proofs/A.antt");
        for bad in [b"\x00", b"\x1b", b"\xff"] {
            fs::write(&file, bad).unwrap();
            assert!(antt(dir.path()).is_err());
        }
        fs::File::create(file)
            .unwrap()
            .set_len(MAX_FILE as u64 + 1)
            .unwrap();
        assert!(antt(dir.path()).is_err());
        let deep = tempfile::tempdir().unwrap();
        fs::create_dir_all(deep.path().join("lemmas").join("x/".repeat(32))).unwrap();
        assert!(antt(deep.path()).is_err());
    }
}
