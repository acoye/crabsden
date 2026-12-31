//! Only named modules and dependency library roots in an opted-in Rattle
//! workspace can be links. Never let the OS follow a link when opening it.
use super::{Diagnostic, Language, Result, valid_path};
use std::{collections::BTreeMap, fs::File, path::Path};

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "module-link",
        "expected a single relative source-file link inside the workspace with the same extension",
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn destination(base: &Path, name: &str) -> Result<String> {
    use rustix::fs::readlinkat_raw;
    // The logical source name is already validated. Pin the directory
    // using the same no-follow walk as all ordinary source reads.
    let (parent, leaf) = name.rsplit_once('/').ok_or_else(invalid)?;
    let dir = crate::anneal::open(base, parent)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let mut buffer = [0; 1025];
    let len = readlinkat_raw(&dir, leaf, &mut buffer[..]).map_err(|_| invalid())?;
    if len == buffer.len() {
        return Err(invalid());
    }
    let raw = std::str::from_utf8(&buffer[..len]).map_err(|_| invalid())?;
    let mut dest = Path::new(parent).to_owned();
    // Only ascend through the known logical parents, never through an
    // unchecked component such as a directory link followed by "..".
    let mut down = false;
    for part in raw.split('/') {
        match part {
            "." if !down => {}
            ".." if !down && dest.pop() => {}
            "" | ".." | "." => return Err(invalid()),
            _ => {
                down = true;
                dest.push(part);
            }
        }
    }
    let path = dest.to_str().ok_or_else(invalid)?;
    if !down
        || !valid_path(path, Language::Rattle)
        || dest.extension() != Path::new(name).extension()
    {
        return Err(invalid());
    }
    Ok(path.to_owned())
}

pub(super) fn open(
    base: &Path,
    name: &str,
    links: Option<&mut BTreeMap<String, String>>,
) -> Result<Option<File>> {
    match crate::anneal::open(base, name) {
        Ok(file) => Ok(file),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Err(e)
            if links.is_some()
                && e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) =>
        {
            let path = destination(base, name)?;
            let file = crate::anneal::open(base, &path)
                .map_err(|_| invalid())?
                .ok_or_else(invalid)?;
            if !file.metadata().map_err(|_| invalid())?.is_file() {
                return Err(invalid());
            }
            links.expect("checked above").insert(name.into(), path);
            Ok(Some(file))
        }
        Err(error) => Err(Diagnostic::new(
            "module-source",
            format!("cannot open module {name}: {error}"),
        )),
    }
}
