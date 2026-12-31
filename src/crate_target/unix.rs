//! Immutable adapters for operations missing from stable std.
//! The checker builds these bytes in isolation, never the emitted manifest.
use super::TargetReport;

// Keep the checked-in adapter and the signature emitted into callers in sync.
#[cfg(unix)]
const _: fn(std::fs::File) -> std::io::Result<usize> = crabsden_unix::close;
#[cfg(unix)]
const _: fn(&[u8]) -> bool = crabsden_unix::probe;

pub(crate) const NAME: &str = "crabsden_unix";

pub(crate) struct Adapter {
    pub cache_manifest: &'static str,
    pub lock: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

const BASE: &str = include_str!("../../runtime/unix/base/src/lib.rs");
const TCP: Adapter = Adapter {
    cache_manifest: "runtime/unix/tcp/Cargo.toml",
    lock: include_str!("../../runtime/unix/tcp/Cargo.lock"),
    files: &[
        (
            "Cargo.toml",
            include_str!("../../runtime/unix/tcp/Cargo.toml"),
        ),
        (
            "src/lib.rs",
            include_str!("../../runtime/unix/tcp/src/lib.rs"),
        ),
        (
            "src/diag.rs",
            include_str!("../../runtime/unix/tcp/src/diag.rs"),
        ),
    ],
};
const PROCESS_SOURCE: &str = include_str!("../../runtime/unix/process/src/lib.rs");
// Keep the original process archive byte-for-byte, including its final newline.
// The pipe extension is the only additional module in the current adapter.
const PIPE_MODULE: &str = "\nmod pipes;\npub use pipes::{fcntl_dupfd, pipe};\n";
const PROCESS: Adapter = Adapter {
    cache_manifest: "runtime/unix/process/Cargo.toml",
    lock: include_str!("../../runtime/unix/process/Cargo.lock"),
    files: &[
        (
            "Cargo.toml",
            include_str!("../../runtime/unix/process/Cargo.toml"),
        ),
        (
            "src/lib.rs",
            PROCESS_SOURCE
                .split_at(PROCESS_SOURCE.len() - PIPE_MODULE.len())
                .0,
        ),
    ],
};

const PIPES: Adapter = Adapter {
    files: &[
        PROCESS.files[0],
        ("src/lib.rs", PROCESS_SOURCE),
        (
            "src/pipes.rs",
            include_str!("../../runtime/unix/process/src/pipes.rs"),
        ),
    ],
    ..PROCESS
};

// Activate the existing locked rustix dependency's pipe API exclusively in
// transfer binaries. Historical process and pipe receipts retain their bytes.
const TRANSFER: Adapter = Adapter {
    files: &[
        (
            "Cargo.toml",
            concat!(
                include_str!("../../runtime/unix/process/Cargo.toml"),
                "\n[features]\ndefault = [\"rustix/pipe\"]\n",
            ),
        ),
        (
            "src/lib.rs",
            concat!(
                include_str!("../../runtime/unix/process/src/lib.rs"),
                "\n#[cfg(not(all(target_os = \"linux\", target_arch = \"x86_64\")))]\n",
                "compile_error!(\"pipe transfers require x86-64 Linux\");\n",
                "mod transfer;\npub use transfer::{splice, tee};\n",
            ),
        ),
        PIPES.files[2],
        (
            "src/transfer.rs",
            include_str!("../../runtime/unix/process/src/transfer.rs"),
        ),
    ],
    ..PROCESS
};

pub(crate) fn uses_transfer(target: &TargetReport) -> bool {
    target.files.values().any(|file| {
        file.memory_edits
            .iter()
            .any(|e| e.operation == "linux-process-transfer")
    })
}

pub(super) fn uses_pipes(target: &TargetReport) -> bool {
    target.files.values().any(|file| {
        file.memory_edits
            .iter()
            .any(|e| matches!(e.operation, "linux-process-pipe" | "linux-process-transfer"))
    })
}

pub(super) fn uses_process(target: &TargetReport) -> bool {
    target.files.values().any(|file| {
        file.memory_edits
            .iter()
            .any(|e| process_operation(e.operation))
    })
}

pub(super) fn process_operation(operation: &str) -> bool {
    matches!(
        operation,
        "linux-process" | "linux-process-pipe" | "linux-process-transfer"
    )
}
// Closed diagnostic-only binaries have no other runtime needs. Reuse the
// existing locked dependency graph without changing archived file adapters.
const SIGILL: Adapter = Adapter {
    cache_manifest: "runtime/unix/base/Cargo.toml",
    lock: include_str!("../../runtime/unix/base/Cargo.lock"),
    files: &[
        (
            "Cargo.toml",
            include_str!("../../runtime/unix/base/Cargo.toml"),
        ),
        (
            "src/lib.rs",
            include_str!("../../runtime/unix/src/sigill.rs"),
        ),
    ],
};
const FILES: Adapter = Adapter {
    cache_manifest: "runtime/unix/base/Cargo.toml",
    lock: include_str!("../../runtime/unix/base/Cargo.lock"),
    files: &[
        (
            "Cargo.toml",
            include_str!("../../runtime/unix/base/Cargo.toml"),
        ),
        ("src/lib.rs", BASE),
    ],
};
const SOCKETS: Adapter = Adapter {
    cache_manifest: "runtime/unix/Cargo.toml",
    lock: include_str!("../../runtime/unix/Cargo.lock"),
    files: &[
        ("Cargo.toml", include_str!("../../runtime/unix/Cargo.toml")),
        ("src/lib.rs", include_str!("../../runtime/unix/src/lib.rs")),
        ("base/src/lib.rs", BASE),
        (
            "src/linux.rs",
            include_str!("../../runtime/unix/src/linux.rs"),
        ),
        (
            "src/options.rs",
            include_str!("../../runtime/unix/src/options.rs"),
        ),
    ],
};

/// Check whole identifiers, including raw names and macro arguments.
/// A comment or string naming the helper cannot import it.
pub(super) fn mentions(source: &str, native: bool) -> bool {
    if !source.contains(NAME) {
        return false;
    }
    let preview;
    let code = if native {
        let Ok(masked) = crate::reverse::preview(source) else {
            return true;
        };
        preview = masked;
        preview.as_str()
    } else {
        source
    };
    let Ok(stream) = code.parse::<proc_macro2::TokenStream>() else {
        return true;
    };
    let mut pending = vec![stream];
    while let Some(stream) = pending.pop() {
        for token in stream {
            match token {
                proc_macro2::TokenTree::Group(g) => pending.push(g.stream()),
                proc_macro2::TokenTree::Ident(id) if crate::forward::name(&id) == NAME => {
                    return true;
                }
                _ => {}
            }
        }
    }
    false
}

// A mixed graph shares one runtime, hence one descriptor registry. Avoid
// changing the generated bytes of file-only and signal-only archives.
pub(crate) fn adapter(target: &TargetReport) -> Option<&'static Adapter> {
    if target
        .files
        .values()
        .any(|file| file.borrowed_tcp_calls.is_some())
    {
        return Some(&TCP);
    }
    if uses_transfer(target) {
        return Some(&TRANSFER);
    }
    if uses_pipes(target) {
        return Some(&PIPES);
    }
    if uses_process(target) {
        return Some(&PROCESS);
    }
    if target
        .files
        .values()
        .any(|file| file.sigill_aborts.is_some())
    {
        return Some(&SIGILL);
    }
    let mut selected = None;
    for node in std::iter::once(target).chain(target.dependencies.values().map(Box::as_ref)) {
        if node.unix_runtime {
            if node
                .files
                .values()
                .any(|file| file.socket_imports.is_some())
            {
                return Some(&SOCKETS);
            }
            selected = Some(&FILES);
        }
    }
    selected
}

#[cfg(test)]
#[test]
fn original_process_adapter_stays_reproducible() {
    assert_eq!(
        PROCESS_SOURCE.strip_suffix(PIPE_MODULE),
        Some(PROCESS.files[1].1)
    );
    assert_eq!(
        crate::package::digest(PROCESS.files[1].1),
        "50e1f940f992f1fade59b4c593763490a76db4b07f31e011ca855e53fda4c9c6"
    );
    assert_eq!(
        crate::package::digest(PIPES.files[0].1),
        "88687c5b955c8da4980a58c451f5c48c0416ce3c4f5d393ad5ce935f01ceeb77"
    );
    assert_eq!(
        crate::package::digest(PIPES.files[1].1),
        "33b91dbafc0900f0cac0715726d21502cbda5e6e1f7f97cc65d5c3a1fa65d457"
    );
    assert_eq!(
        crate::package::digest(PIPES.files[2].1),
        "b1c25460c4c79a1502ae660dca0a7a53e3f19756e1b98f380c3840ab550317f1"
    );
}
