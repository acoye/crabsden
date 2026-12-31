//! Independent replay of an exact, previously audited Lean export.
//! The caller trusts these local tools and libraries. No new MIR is
//! captured and no Anneal sandbox, comparator or verifier is run here.
use super::{LeanToolchain, inspect, runner};
use crate::{Diagnostic, Result, package::digest};
use std::{
    collections::BTreeMap,
    env, fs,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

const STREAM: &str = "proof_full.ndjson";
const LOG: &str = "kernel.txt";

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

fn error(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("lean-replay", message)
}

// Synchronous elaboration matters even when both proofs type-check:
// asynchronous elaboration can assign different names to match helpers.
pub(super) fn configure(command: &mut Command, module: &str) {
    command.args(["-j1", "-DElab.async=false", "-Ddebug.skipKernelTC=false"]);
    if module == "Spec" {
        command.args(["-DautoImplicit=false", "-DrelaxedAutoImplicit=false"]);
    }
}

pub(super) struct Replay<'a> {
    tools: &'a LeanToolchain,
    bin: &'a Path,
    pin: &'a str,
}

impl<'a> Replay<'a> {
    pub(super) fn new(tools: &'a LeanToolchain, pin: &'a str) -> Result<Self> {
        let bin = tools
            .lean
            .parent()
            .filter(|_| tools.lean.file_name().is_some_and(|s| s == "lean"))
            .ok_or_else(|| error("expected the trusted executable named lean"))?;
        if !runner::executable(&bin.join("leanexport")) || !runner::executable(&bin.join("con-ron"))
        {
            return Err(error("expected trusted leanexport and con-ron beside lean"));
        }
        // leanexport runs lean by name to discover its sysroot. Do not
        // inherit PATH or allow a separator to add a second search root.
        env::join_paths([bin]).map_err(|_| error("invalid Lean executable directory"))?;
        Ok(Self { tools, bin, pin })
    }

    pub(super) fn run(
        &self,
        dir: &Path,
        known: &mut BTreeMap<String, String>,
        budget: Duration,
    ) -> Result<()> {
        let child = |name: &str, output: &str| -> Result<Command> {
            let file = fs::File::create_new(dir.join(output))
                .map_err(|_| error("could not create private replay output"))?;
            let mut command = Command::new(self.bin.join(name));
            command
                .current_dir(dir)
                .env_clear()
                .stdin(Stdio::null())
                .stdout(file)
                .stderr(Stdio::null());
            Ok(command)
        };
        let mut export = child("leanexport", STREAM)?;
        export
            .env("PATH", self.bin)
            .env("LEAN_PATH", self.tools.search_path(dir)?)
            .args(["Expected", "Proof", "--", "Expected.claim", "Proof.verify"]);
        runner::invoke(export, budget, "leanexport").map_err(|e| error(e.message))?;

        // Match every byte before any kernel invocation. An exit code
        // alone cannot establish that the stream includes the theorem.
        let hash = digest(
            runner::read(dir, STREAM, super::MAX_FILE)
                .map_err(|_| error("missing, oversized or invalid Lean export"))?,
        );
        if hash != self.pin {
            return Err(error(
                "Lean proof export differs from the pinned Anneal audit",
            ));
        }
        known.insert(STREAM.to_owned(), hash);
        inspect(dir, known, None)?;

        let mut kernel = child("con-ron", LOG)?;
        kernel.args(["--verified", "--jobs=1", STREAM]);
        runner::invoke(kernel, budget, "con-ron").map_err(|e| error(e.message))?;
        let failed = || error("expected explicit con-ron acceptance in verified mode");
        let log = runner::read(dir, LOG, 256).map_err(|_| failed())?;
        let count = std::str::from_utf8(&log)
            .ok()
            .and_then(|line| line.strip_prefix("con-ron: accepted "))
            .and_then(|line| line.strip_suffix(" declarations (--verified)\n"))
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u64>().ok());
        if !matches!(count, Some(1..)) {
            return Err(failed());
        }
        known.insert(LOG.to_owned(), digest(log));
        inspect(dir, known, None)
    }
}
