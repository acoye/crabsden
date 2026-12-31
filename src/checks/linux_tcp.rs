//! Choose one ABI for the entire graph, independently of migrated manifests.
use super::{io, rustc};
use crate::{Diagnostic, Result, crate_target::TargetReport};
use std::path::{Path, PathBuf};

pub(super) const MUSL: &str = "x86_64-unknown-linux-musl";

pub(super) fn required(root: &TargetReport) -> bool {
    std::iter::once(root)
        .chain(root.dependencies.values().map(Box::as_ref))
        .any(|target| {
            crate::crate_target::unix::uses_transfer(target)
                || target.files.values().any(|file| file.linux_tcp_required)
        })
}

pub(super) struct Target {
    pub triple: String,
    /// Absent for a native Linux build. Otherwise use only the toolchain linker.
    pub linker: Option<PathBuf>,
}

impl Target {
    pub(super) fn detect(dir: &Path) -> Result<Self> {
        let version = rustc(dir).arg("-vV").output().map_err(io)?;
        let text = String::from_utf8_lossy(&version.stdout);
        let host = text
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .filter(|host| version.status.success() && !host.is_empty())
            .ok_or_else(|| Diagnostic::new("compiler", "cannot determine the stable rustc host"))?;
        if host.starts_with("x86_64-unknown-linux-") {
            return Ok(Self {
                triple: host.into(),
                linker: None,
            });
        }
        let output = rustc(dir)
            .args(["--print", "sysroot"])
            .output()
            .map_err(io)?;
        let root = Path::new(
            std::str::from_utf8(&output.stdout)
                .unwrap_or_default()
                .trim_end(),
        );
        if !output.status.success() || !root.is_absolute() {
            return Err(Diagnostic::new(
                "compiler",
                "cannot locate the stable Rust sysroot",
            ));
        }
        Self::cross(&root.join("lib/rustlib"), host)
    }

    fn cross(rustlib: &Path, host: &str) -> Result<Self> {
        let libs = rustlib.join(MUSL).join("lib");
        let installed = std::fs::read_dir(libs).is_ok_and(|mut entries| {
            entries.any(|entry| {
                entry.is_ok_and(|entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    name.starts_with("libstd-") && name.ends_with(".rlib") && entry.path().is_file()
                })
            })
        });
        if !installed {
            return Err(Diagnostic::new(
                "compiler",
                format!(
                    "Linux validation requires stable Rust for {MUSL}. Run rustup target add --toolchain stable {MUSL}"
                ),
            ));
        }
        let linker = rustlib
            .join(host)
            .join("bin")
            .join(format!("rust-lld{}", std::env::consts::EXE_SUFFIX));
        if !linker.is_file() {
            return Err(Diagnostic::new(
                "compiler",
                "Linux validation requires the bundled rust-lld. Repair the stable Rust toolchain",
            ));
        }
        Ok(Self {
            triple: MUSL.into(),
            linker: Some(linker),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_cross_components_stop_before_compiling() {
        let dir = tempfile::tempdir().unwrap();
        let probe = || {
            Target::cross(dir.path(), "aarch64-apple-darwin")
                .err()
                .unwrap()
        };
        assert!(
            probe()
                .message
                .contains(&format!("rustup target add --toolchain stable {MUSL}"))
        );
        let lib = dir.path().join(MUSL).join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("libstd-placeholder.rlib"), []).unwrap();
        assert!(probe().message.contains("rust-lld"));
    }
}
