use super::{Diagnostic, Language, Result, io};
use crate::{anneal, tree};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) struct Input {
    pub base: PathBuf,
    pub root: PathBuf,
    pub edition: String,
    pub binary: bool,
}

fn invalid(message: &str) -> Diagnostic {
    Diagnostic::new("crate-target", message)
}

pub(super) fn optional(base: &Path, path: &str) -> Result<Option<String>> {
    let Some(file) = anneal::open(base, path).map_err(io)? else {
        return Ok(None);
    };
    let max = 1024 * 1024;
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() || meta.len() > max {
        return Err(invalid("expected a regular manifest of at most 1 MiB"));
    }
    let mut text = String::new();
    file.take(max + 1).read_to_string(&mut text).map_err(io)?;
    if text.len() as u64 > max {
        return Err(invalid("manifest exceeded its limit"));
    }
    Ok(Some(text))
}

const MAX_TARGETS: usize = 256;

#[derive(Deserialize)]
struct Manifest {
    package: Package,
    lib: Option<Library>,
    #[serde(default)]
    bin: Vec<Binary>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    edition: Option<toml::Value>,
    build: Option<toml::Value>,
    autolib: Option<bool>,
    autobins: Option<bool>,
}

#[derive(Deserialize)]
struct Library {
    path: Option<String>,
    #[serde(rename = "proc-macro", alias = "proc_macro")]
    proc_macro: Option<bool>,
    #[serde(rename = "crate-type", alias = "crate_type", default)]
    crate_type: Vec<String>,
}

#[derive(Deserialize)]
struct Binary {
    name: String,
    path: Option<String>,
}

// Only the explicitly supplied Rust source determines which ancestors to
// inspect. No path read from a manifest participates in this search.
fn owner(file: &Path) -> Result<Option<PathBuf>> {
    for (depth, base) in file.ancestors().skip(1).enumerate() {
        if depth > 64 {
            return Err(invalid("target path exceeds the package discovery limit"));
        }
        match base.join("Cargo.toml").symlink_metadata() {
            Ok(meta) if meta.is_file() => {
                let relative = file.strip_prefix(base).expect("ancestor");
                let path = relative
                    .to_str()
                    .filter(|s| tree::valid_path(s, Language::Rust))
                    .ok_or_else(|| invalid("expected a portable package target path"))?;
                // Reopen from the package root before accepting this owner.
                if anneal::open(base, path).map_err(io)?.is_none() {
                    return Err(invalid("missing package target"));
                }
                return Ok(Some(base.to_owned()));
            }
            Ok(_) => return Err(invalid("expected a regular Cargo manifest")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io(error)),
        }
    }
    Ok(None)
}

// Use Cargo as data only. No metadata command, build scripts or dependency
// downloads. The acceptance check compiles exactly one staged target.
fn cargo(base: &Path) -> Result<Option<Manifest>> {
    let Some(text) = optional(base, "Cargo.toml")? else {
        return Ok(None);
    };
    let manifest: Manifest =
        toml::from_str(&text).map_err(|_| invalid("invalid Cargo manifest"))?;
    let package = &manifest.package;
    if package.name.is_empty() || manifest.bin.len() > MAX_TARGETS {
        return Err(invalid(
            "expected a named package with at most 256 binary targets",
        ));
    }
    let build = package.build.as_ref().and_then(toml::Value::as_bool);
    if build != Some(false)
        && (package.build.is_some() || anneal::open(base, "build.rs").map_err(io)?.is_some())
    {
        return Err(invalid(
            "a build script can change the target and is never executed",
        ));
    }
    if manifest.lib.as_ref().is_some_and(|lib| {
        lib.proc_macro == Some(true) || lib.crate_type.iter().any(|ty| ty == "proc-macro")
    }) {
        return Err(invalid(
            "procedural macro crates need a separate translation",
        ));
    }
    Ok(Some(manifest))
}

// Enumerate exactly src/bin/<name>.rs and src/bin/<name>/main.rs. Source
// existence and file type are checked separately via the anchored opener.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn bin_entries(base: &Path) -> Result<Vec<(String, String)>> {
    use rustix::fs::{AtFlags, Dir, FileType, statat};
    const MAX_BIN_ENTRIES: usize = 4096;
    let Some(dir) = anneal::open(base, "src/bin").map_err(io)? else {
        return Ok(vec![]);
    };
    let mut entries = Vec::new();
    let error = |_| invalid("could not enumerate Cargo binary targets");
    for (index, entry) in Dir::read_from(&dir).map_err(error)?.enumerate() {
        if index >= MAX_BIN_ENTRIES {
            return Err(invalid("too many entries in src/bin"));
        }
        let entry = entry.map_err(error)?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| invalid("non-UTF-8 binary name"))?;
        if name.starts_with('.') {
            continue;
        }
        let stat = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(error)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => entries.push((name.into(), format!("src/bin/{name}/main.rs"))),
            FileType::RegularFile => {
                if let Some(stem) = name.strip_suffix(".rs") {
                    entries.push((stem.into(), format!("src/bin/{name}")));
                }
            }
            _ => return Err(invalid("refusing a linked or special Cargo binary entry")),
        }
    }
    Ok(entries)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn bin_entries(base: &Path) -> Result<Vec<(String, String)>> {
    if base.join("src/bin").try_exists().map_err(io)? {
        return Err(invalid(
            "automatic binary discovery requires Linux or macOS",
        ));
    }
    Ok(vec![])
}

fn roots(
    base: &Path,
    manifest: Option<&Manifest>,
    language: Language,
    requested: Option<&Path>,
) -> Result<(PathBuf, bool)> {
    let mut candidates = BTreeMap::new();
    let mut binaries = BTreeSet::new();
    let mut check = |path: &str, binary: Option<&str>, declared: bool| -> Result<()> {
        if !tree::valid_path(path, language) {
            return Err(invalid("expected a portable crate-relative target path"));
        }
        if let Some(file) = anneal::open(base, path).map_err(io)? {
            if !file.metadata().map_err(io)?.is_file()
                || candidates
                    .insert(PathBuf::from(path), binary.is_some())
                    .is_some()
                || binary.is_some_and(|name| !binaries.insert(name.to_owned()))
                || candidates.len() > MAX_TARGETS
            {
                return Err(invalid("ambiguous, non-regular or excessive Cargo targets"));
            }
        } else if declared {
            return Err(invalid("missing declared target source"));
        }
        Ok(())
    };
    if let Some(manifest) = manifest {
        let package = &manifest.package;
        if let Some(lib) = &manifest.lib {
            check(lib.path.as_deref().unwrap_or("src/lib.rs"), None, true)?;
        } else if package.autolib != Some(false) {
            check("src/lib.rs", None, false)?;
        }
        let mut declared = BTreeMap::new();
        let mut explicit_paths = BTreeSet::new();
        for bin in &manifest.bin {
            if bin.name.is_empty()
                || declared
                    .insert(bin.name.as_str(), bin.path.is_none())
                    .is_some()
            {
                return Err(invalid("missing or duplicate Cargo binary name"));
            }
            if let Some(path) = &bin.path {
                check(path, Some(&bin.name), true)?;
                explicit_paths.insert(path.as_str());
            }
        }
        // A named binary with an explicit conventional path can be
        // renamed. Its original path must not also become an auto target.
        let infer = |name: &str, path: &str| {
            !explicit_paths.contains(path)
                && declared
                    .get(name)
                    .copied()
                    .unwrap_or(package.autobins != Some(false))
        };
        if infer(&package.name, "src/main.rs") {
            check("src/main.rs", Some(&package.name), false)?;
        }
        if package.autobins != Some(false) || declared.values().any(|infer| *infer) {
            for (name, path) in bin_entries(base)? {
                if infer(&name, &path) {
                    check(&path, Some(&name), false)?;
                }
            }
        }
        if declared
            .into_iter()
            .any(|(name, inferred)| inferred && !binaries.contains(name))
        {
            return Err(invalid("missing declared binary source"));
        }
    } else {
        check("src/lib.rs", None, false)?;
        check("src/main.rs", Some("main"), false)?;
        if language == Language::Rattle {
            check("src/lib.rt", None, false)?;
            check("src/main.rt", Some("main"), false)?;
        }
    }
    anneal::validate_set(
        candidates
            .keys()
            .map(|p| p.to_str().expect("validated path")),
    )
    .map_err(|_| invalid("conflicting target source paths"))?;
    if let Some(path) = requested {
        return candidates
            .remove_entry(path)
            .ok_or_else(|| invalid("file is not a library or binary target of this package"));
    }
    match candidates.len() {
        1 => Ok(candidates.pop_first().expect("one candidate")),
        0 => Err(invalid(
            "no conventional crate root, supply a target source file",
        )),
        _ => Err(invalid(
            "multiple targets, supply one crate root file explicitly",
        )),
    }
}

impl Input {
    pub fn find(input: &Path, language: Language, explicit: Option<&str>) -> Result<Self> {
        let absolute = std::path::absolute(input).map_err(io)?;
        let input = absolute.as_path();
        let metadata = input.symlink_metadata().map_err(io)?;
        let mut base = input.to_owned();
        if metadata.is_file() {
            if language == Language::Rust
                && let Some(package) = owner(input)?
            {
                base = package;
            } else {
                base.pop();
                if base.ends_with("src") {
                    base.pop();
                }
            }
        } else if !metadata.is_dir() {
            return Err(invalid("expected an ordinary source file or directory"));
        }
        let root = metadata
            .is_file()
            .then(|| input.strip_prefix(&base).expect("ancestor").to_path_buf());
        let manifest = match language {
            Language::Rust => cargo(&base)?,
            Language::Rattle => None,
        };
        let (root, binary) = if let Some(root) = root.as_ref().filter(|_| manifest.is_none()) {
            let binary = root.file_stem().is_some_and(|s| s == "main");
            (root.to_owned(), binary)
        } else {
            roots(&base, manifest.as_ref(), language, root.as_deref())?
        };
        let authored = if let Some(manifest) = &manifest {
            match manifest.package.edition.as_ref() {
                Some(toml::Value::String(value)) => Some(value.clone()),
                Some(toml::Value::Table(t))
                    if t.len() == 1
                        && t.get("workspace").and_then(toml::Value::as_bool) == Some(true) =>
                {
                    if explicit.is_none() {
                        return Err(invalid("an inherited edition needs --edition"));
                    }
                    None
                }
                Some(_) => return Err(invalid("invalid Cargo package edition")),
                None => Some("2015".into()),
            }
        } else if language == Language::Rattle
            && let Some(build) = optional(&base, "BUILD.bazel")?
        {
            // Recover only our literal option. Never evaluate Starlark.
            let mut found = build.lines().filter_map(|line| {
                line.trim()
                    .strip_prefix("crate_edition = \"")?
                    .strip_suffix("\",")
            });
            let first = found.next().map(str::to_owned);
            if (first.is_none() && build.contains("crate_edition") || found.next().is_some())
                && explicit.is_none()
            {
                return Err(invalid("ambiguous Bazel edition, supply --edition"));
            }
            first
        } else {
            None
        };
        if let (Some(a), Some(b)) = (&authored, explicit)
            && a != b
        {
            return Err(invalid("edition disagrees with the declared target"));
        }
        let edition = explicit
            .map(str::to_owned)
            .or(authored)
            .unwrap_or_else(|| "2024".into());
        if !matches!(edition.as_str(), "2015" | "2018" | "2021" | "2024") {
            return Err(invalid("unsupported Rust edition"));
        }
        Ok(Self {
            base,
            root,
            edition,
            binary,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const HEADER: &str = "[package]\nname='sample'\nedition='2021'\n";

    fn file(dir: &Path, path: &str, source: &str) -> PathBuf {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, source).unwrap();
        path
    }

    fn rust(path: &Path) -> Result<Input> {
        Input::find(path, Language::Rust, None)
    }

    #[test]
    fn explicit_roots_use_the_nearest_manifest_and_declared_kind() {
        let tmp = tempfile::tempdir().unwrap();
        file(tmp.path(), "Cargo.toml", "[workspace]\nmembers=['member']");
        let dir = tmp.path().join("member");
        file(
            &dir,
            "Cargo.toml",
            &format!(
                "{HEADER}autobins=false\n[lib]\npath='core/main.rs'\n[[bin]]\nname='show'\npath='app/tools/show.rs'"
            ),
        );
        let lib = file(&dir, "core/main.rs", "pub fn show() {}");
        let binary = file(&dir, "app/tools/show.rs", "fn main() {}");
        assert!(rust(&dir).is_err());
        assert!(!rust(&lib).unwrap().binary);
        let target = rust(&binary).unwrap();
        assert_eq!(target.base, dir);
        assert!(target.binary);
        assert_eq!(target.root, Path::new("app/tools/show.rs"));
        assert_eq!(target.edition, "2021");
        assert!(Input::find(&binary, Language::Rust, Some("2024")).is_err());
        assert!(rust(&file(&dir, "src/bin/extra.rs", "")).is_err());
        assert!(rust(&file(&dir, "core/helper.rs", "")).is_err());
        file(&dir, "build.rs", "fn main() {}");
        assert!(rust(&binary).is_err());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn auto_binary_paths_and_name_collisions_are_checked_for_both_input_forms() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        file(dir, "Cargo.toml", HEADER);
        let bin = file(dir, "src/bin/show.rs", "fn main() {}");
        assert!(rust(dir).unwrap().binary);
        assert_eq!(rust(&bin).unwrap().edition, "2021");
        let nested = file(dir, "src/bin/other/main.rs", "fn main() {}");
        assert!(rust(&nested).unwrap().binary);
        assert!(rust(dir).is_err());
        file(dir, "src/bin/show/main.rs", "fn main() {}");
        assert!(rust(&bin).is_err());
        assert!(rust(dir).is_err());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn inferred_and_explicit_names_cannot_create_duplicate_binaries() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        file(dir, "Cargo.toml", HEADER);
        let main = file(dir, "src/main.rs", "fn main() {}");
        file(dir, "src/bin/sample.rs", "fn main() {}");
        assert!(rust(&main).is_err());
        file(
            dir,
            "Cargo.toml",
            &format!("{HEADER}[[bin]]\nname='renamed'\npath='src/main.rs'"),
        );
        assert!(rust(&main).unwrap().binary);
        file(
            dir,
            "Cargo.toml",
            &format!("{HEADER}autobins=false\n[[bin]]\nname='sample'"),
        );
        assert!(rust(dir).is_err());
    }

    #[test]
    fn malformed_target_fields_and_nonlocal_sources_never_fall_back_to_a_library() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("crate");
        let root = file(&dir, "src/lib.rs", "");
        file(tmp.path(), "external.rs", "");
        for bad in [
            "autobins='no'",
            "autolib=0",
            "[lib]\npath=false",
            "[lib]\npath='../external.rs'",
            "[lib]\nproc-macro='true'",
            "[lib]\ncrate-type=['proc-macro']",
            "[bin]\nname='bad'",
            "[[bin]]\npath='src/lib.rs'",
            "[[bin]]\nname='bad'\npath='src/lib.rs'",
            "[[bin]]\nname='missing'",
            "[[bin]]\nname='a'\n[[bin]]\nname='a'",
        ] {
            file(&dir, "Cargo.toml", &format!("{HEADER}{bad}"));
            assert!(rust(&root).is_err(), "{bad}");
            assert!(rust(&dir).is_err(), "{bad}");
        }
        file(&dir, "Cargo.toml", "[package]\nname='demo'\nedition=2021");
        assert!(Input::find(&root, Language::Rust, Some("2021")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn linked_binary_sources_are_not_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("crate");
        file(&dir, "Cargo.toml", HEADER);
        let file = file(tmp.path(), "external/main.rs", "fn main() {}");
        fs::create_dir_all(dir.join("src/bin")).unwrap();
        let linked = dir.join("src/bin/show");
        std::os::unix::fs::symlink(file.parent().unwrap(), &linked).unwrap();
        assert!(rust(&dir).is_err());
        assert!(rust(&linked.join("main.rs")).is_err());
    }

    #[test]
    fn explicit_staged_roots_without_cargo_preserve_dialect_and_edition() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let plain = file(dir, "src/lib.rs", "");
        let rt = file(dir, "src/main.rt", "fn main() {}");
        assert!(!rust(&plain).unwrap().binary);
        assert!(Input::find(&rt, Language::Rattle, None).unwrap().binary);
        file(dir, "BUILD.bazel", "    crate_edition = \"2018\",\n");
        let target = Input::find(&plain, Language::Rattle, None).unwrap();
        assert_eq!(target.edition, "2018");
        assert_eq!(target.root, Path::new("src/lib.rs"));
        assert!(!target.binary);
    }
}
