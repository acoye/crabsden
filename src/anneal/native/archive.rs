//! Read only the three archived inputs. Interpret their bytes separately.
use crate::{Diagnostic, Result};
use std::path::Path;

pub(super) struct Inputs {
    pub receipt: Vec<u8>,
    pub captured: Vec<u8>,
    pub expected: Vec<u8>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const MAX_FILE: u64 = 8 * 1024 * 1024; // Same limit as the fresh verifier receipt.

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn read(dir: &Path) -> Result<Inputs> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
    use std::{fs::File, io::Read};

    // The caller chooses the parent. Pin the final directory once, including
    // when the supplied path ends in a slash or "/.".
    let bad_dir = || {
        Diagnostic::new(
            "anneal-archive",
            "expected an ordinary Anneal archive directory",
        )
    };
    let root = crate::anneal::open(dir, ".")
        .map_err(|_| bad_dir())?
        .ok_or_else(bad_dir)?;
    let member = |name: &str| -> Result<Vec<u8>> {
        let invalid = || {
            Diagnostic::new(
                "anneal-archive",
                format!(
                    "expected {name} to be a nonempty regular file with one link and at most 8 MiB"
                ),
            )
        };
        // Avoid opening devices. Recheck the opened descriptor in case the
        // directory entry changed after inspection.
        let entry = statat(&root, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| invalid())?;
        if FileType::from_raw_mode(entry.st_mode) != FileType::RegularFile || entry.st_nlink != 1 {
            return Err(invalid());
        }
        let flags =
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
        let file = File::from(openat(&root, name, flags, Mode::empty()).map_err(|_| invalid())?);
        let stat = fstat(&file).map_err(|_| invalid())?;
        let size = u64::try_from(stat.st_size).map_err(|_| invalid())?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || stat.st_nlink != 1
            || (stat.st_dev, stat.st_ino) != (entry.st_dev, entry.st_ino)
            || !(1..=MAX_FILE).contains(&size)
        {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        (&file)
            .take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid())?;
        let after = fstat(&file).map_err(|_| invalid())?;
        if bytes.len() as u64 != size || after.st_size != stat.st_size || after.st_nlink != 1 {
            return Err(invalid());
        }
        Ok(bytes)
    };
    Ok(Inputs {
        receipt: member("receipt.json")?,
        captured: member("Captured.lean")?,
        expected: member("Expected.lean")?,
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn read(_dir: &Path) -> Result<Inputs> {
    Err(Diagnostic::new(
        "anneal-archive",
        "Anneal archive inspection requires Linux or macOS",
    ))
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    const NAMES: [&str; 3] = ["receipt.json", "Captured.lean", "Expected.lean"];

    fn archive() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in NAMES {
            fs::write(dir.path().join(name), name).unwrap();
        }
        dir
    }

    fn rejected(path: &Path) {
        let Err(error) = read(path) else {
            panic!("accepted invalid archive")
        };
        assert_eq!(error.code, "anneal-archive");
        assert!(!error.message.contains('/'));
    }

    #[test]
    fn reads_fixed_names_as_exact_bytes_including_the_size_limit() {
        let dir = archive();
        let root = dir.path();
        fs::write(root.join("Captured.lean"), b"\x00\xff\r\n").unwrap();
        fs::write(root.join("Expected.lean"), vec![7; MAX_FILE as usize]).unwrap();
        symlink("ignored", root.join("extra")).unwrap();
        let inputs = read(root).unwrap();
        assert_eq!(inputs.receipt, b"receipt.json");
        assert_eq!(inputs.captured, b"\x00\xff\r\n");
        assert_eq!(inputs.expected.len() as u64, MAX_FILE);
        assert!(inputs.expected.iter().all(|byte| *byte == 7));
    }

    #[test]
    fn rejects_missing_empty_oversized_and_linked_members() {
        for name in NAMES {
            let dir = archive();
            let root = dir.path();
            let entry = root.join(name);
            let original = root.join("original");
            fs::rename(&entry, &original).unwrap();
            rejected(root);
            symlink(&original, &entry).unwrap();
            rejected(root);
            fs::remove_file(&entry).unwrap();
            fs::hard_link(&original, &entry).unwrap();
            rejected(root);
            fs::remove_file(&entry).unwrap();
            let file = fs::File::create_new(&entry).unwrap();
            rejected(root);
            file.set_len(MAX_FILE + 1).unwrap();
            rejected(root);
        }
    }

    #[test]
    fn refuses_linked_directories_and_special_members() {
        let dir = archive();
        let root = dir.path();
        let link = root.join("link");
        symlink(".", &link).unwrap();
        for spelling in [&link, &link.join(""), &link.join(".")] {
            rejected(spelling);
        }
        let file = root.join("receipt.json");
        rejected(&file);
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        rejected(root);
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{CWD, Mode, mkfifoat};
            fs::remove_dir(&file).unwrap();
            mkfifoat(CWD, &file, Mode::RUSR).unwrap();
            rejected(root);
        }
    }
}
