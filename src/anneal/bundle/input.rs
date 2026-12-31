use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::Path,
};

use super::{Result, reject};

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub(super) const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;

fn valid_part(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !stem.is_empty()
        && !part.ends_with('.')
        && part.len() <= 255
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        && !matches!(stem.as_str(), "CON" | "NUL" | "AUX" | "PRN")
        && !matches!(
            stem.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
}

fn validate(name: &str) -> Result<()> {
    if name.len() > 1024 || !name.split('/').all(valid_part) {
        return Err(reject(
            "Anneal input paths must be clean portable relative paths",
        ));
    }
    Ok(())
}

// Names must be unambiguous when restored on case-insensitive filesystems.
// Check directory spellings as well as file/ancestor conflicts.
pub(crate) fn validate_set<'a>(names: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = BTreeMap::new();
    for name in names {
        validate(name)?;
        for path in Path::new(name)
            .ancestors()
            .take_while(|p| !p.as_os_str().is_empty())
        {
            let prefix = path.to_str().expect("validated ASCII");
            let file = prefix == name;
            if let Some((prior, prior_file)) =
                seen.insert(prefix.to_ascii_lowercase(), (prefix, file))
                && (prior != prefix || prior_file || file)
            {
                return Err(reject("duplicate or conflicting Anneal input paths"));
            }
        }
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn open(directory: &Path, name: &str) -> io::Result<Option<File>> {
    use rustix::fs::{Mode, OFlags, open, openat};

    // Pin each directory while opening its child. Never follow a symlink,
    // even for missing optional inputs. A FIFO must not block the caller.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut parent = open(
        directory.components().as_path(),
        flags | OFlags::DIRECTORY,
        Mode::empty(),
    )?;
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        let options = if parts.peek().is_some() {
            flags | OFlags::DIRECTORY
        } else {
            flags
        };
        match openat(&parent, part, options, Mode::empty()) {
            Ok(child) => parent = child,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(Some(parent.into()))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn open(directory: &Path, name: &str) -> io::Result<Option<File>> {
    let mut path = directory.components().as_path().to_owned();
    if !path.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("expected an ordinary Anneal directory"));
    }
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let directory = parts.peek().is_some();
        match path.symlink_metadata() {
            Ok(meta) if directory && meta.is_dir() => {}
            Ok(meta) if !directory && meta.is_file() => {}
            Ok(_) => return Err(io::Error::other("expected an ordinary Anneal input path")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    File::open(path).map(Some)
}

pub(crate) fn optional_file(directory: &Path, name: &str) -> Result<Option<String>> {
    validate(name)?;
    let invalid = |e| reject(format!("cannot read Anneal input {name}: {e}"));
    let Some(file) = open(directory, name).map_err(invalid)? else {
        return Ok(None);
    };
    let meta = file.metadata().map_err(invalid)?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return Err(reject(format!(
            "Anneal input {name} must be a regular file of at most 8 MiB"
        )));
    }
    let mut text = String::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(invalid)?;
    if text.len() as u64 > MAX_FILE_BYTES
        || text.chars().any(|c| c.is_control() && !c.is_whitespace())
    {
        return Err(reject(format!("oversized or binary Anneal input {name}")));
    }
    Ok(Some(text))
}

pub(crate) fn read_file(directory: &Path, name: &str) -> Result<String> {
    optional_file(directory, name)?.ok_or_else(|| reject(format!("missing Anneal input {name}")))
}
