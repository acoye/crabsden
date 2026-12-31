use crabsden::{
    Diagnostic, Result,
    anneal::{self, Export},
    checks, project, to_rust,
};
use lexopt::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

mod help;

fn usage(message: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new("usage", format!("{message}. See crabsden --help"))
}

fn print_help(command: Option<&str>) -> Result<()> {
    let text = match command {
        None => help::OVERVIEW.to_owned(),
        Some(name) => help::command(name).ok_or_else(|| usage("unknown command"))?,
    };
    println!("{text}");
    Ok(())
}

/// Name the missing argument. Library errors omit paths because reports keep them.
fn require_path(argument: &str, path: &Path) -> Result<()> {
    std::fs::symlink_metadata(path).map(drop).map_err(|error| {
        Diagnostic::new(
            "io",
            format!("cannot access {argument} {}: {error}", path.display()),
        )
    })
}

fn trusted_path(command: &str, key: &str) -> Result<PathBuf> {
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            usage(format!(
                "{command} requires a trusted absolute path in {key}"
            ))
        })
}

fn native_toolchain() -> Result<anneal::NativeToolchain> {
    let trusted = |key| trusted_path("--verify-anneal", key);
    Ok(anneal::NativeToolchain {
        cli: trusted("ANNEAL_CLI")?,
        capture: trusted("ANNEAL_CAPTURE")?,
        sysroot: trusted("ANNEAL_SYSROOT")?,
        lean: trusted("ANNEAL_LEAN")?,
    })
}

fn lean_toolchain(command: &str) -> Result<anneal::LeanToolchain> {
    let trusted = |key| trusted_path(command, key);
    Ok(anneal::LeanToolchain {
        lean: trusted("CRABSDEN_LEAN")?,
        trusted: trusted("CRABSDEN_LEAN_LIB")?,
        mir_wp: trusted("CRABSDEN_MIR_WP")?,
    })
}

fn run() -> Result<()> {
    let mut args = lexopt::Parser::from_env();
    let mut positionals: Vec<std::ffi::OsString> = Vec::new();
    let mut flags = BTreeSet::new();
    let mut dependencies = BTreeMap::new();
    let mut defines = BTreeMap::new();
    let mut workspace = None;
    let mut name = "migrated".to_owned();
    let mut library = None;
    let mut edition = None;
    let mut archive = None;
    let mut receipt_sha256 = None;
    let (mut output, mut root, mut cache, mut function, mut proof) = (None, None, None, None, None);
    while let Some(arg) = args.next().map_err(usage)? {
        match arg {
            Short('h') | Long("help") => {
                let command = positionals.first().and_then(|arg| arg.to_str());
                return print_help(command.filter(|name| *name != "help"));
            }
            Short('V') | Long("version") => {
                println!("crabsden {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Value(v) => positionals.push(v),
            Long("workspace-define") => {
                flags.insert("workspace-define".to_owned());
                let arg = args.value().map_err(usage)?.string().map_err(usage)?;
                let (key, value) = arg
                    .split_once('=')
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .ok_or_else(|| usage("expected --workspace-define FLAG=VALUE"))?;
                if defines.insert(key.to_owned(), value.to_owned()).is_some() {
                    return Err(usage("duplicate --workspace-define flag"));
                }
            }
            Long("dependency") => {
                let arg = args.value().map_err(usage)?.string().map_err(usage)?;
                let (alias, path) = arg
                    .split_once('=')
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .ok_or_else(|| usage("expected --dependency NAME=PACKAGE"))?;
                if dependencies
                    .insert(alias.to_owned(), PathBuf::from(path))
                    .is_some()
                {
                    return Err(usage("duplicate --dependency name"));
                }
            }
            Long(key) => {
                if !flags.insert(key.to_owned()) {
                    return Err(usage(format!("duplicate --{key}")));
                }
                match key {
                    "out" => output = Some(PathBuf::from(args.value().map_err(usage)?)),
                    "library" => library = Some(PathBuf::from(args.value().map_err(usage)?)),
                    "rattle-root" => root = Some(PathBuf::from(args.value().map_err(usage)?)),
                    "workspace-root" => {
                        workspace = Some(PathBuf::from(args.value().map_err(usage)?))
                    }
                    "repository-cache" => cache = Some(PathBuf::from(args.value().map_err(usage)?)),
                    "anneal" => proof = Some(PathBuf::from(args.value().map_err(usage)?)),
                    "archive" => archive = Some(PathBuf::from(args.value().map_err(usage)?)),
                    "receipt-sha256" => {
                        receipt_sha256 = Some(args.value().map_err(usage)?.string().map_err(usage)?)
                    }
                    "function" => {
                        function = Some(args.value().map_err(usage)?.string().map_err(usage)?)
                    }
                    "name" => name = args.value().map_err(usage)?.string().map_err(usage)?,
                    "edition" => {
                        edition = Some(args.value().map_err(usage)?.string().map_err(usage)?)
                    }
                    "crate" | "core-only" | "restore-rattle" | "require-all" | "portable-abort"
                    | "workspace-links" | "verify-anneal" | "all-functions" => (),
                    "total" | "use-records" | "require-anneal" | "preserve-anneal"
                    | "restore-anneal" | "emit-anneal" | "preserve-rattle" => (),
                    _ => return Err(usage(format!("unknown --{key}"))),
                }
            }
            other => return Err(usage(other.unexpected())),
        }
    }
    if positionals.first().is_some_and(|arg| arg == "help") {
        return match positionals.as_slice() {
            [_] => print_help(None),
            [_, name] => print_help(Some(name.to_str().unwrap_or_default())),
            _ => Err(usage("help takes at most one command")),
        };
    }
    let [cmd, input] = positionals.as_slice() else {
        return Err(usage("expected a command and one input path"));
    };
    let cmd = cmd.to_str().ok_or_else(|| usage("invalid command"))?;
    let input = PathBuf::from(input);
    let forward = matches!(cmd, "to-rattle" | "verify");
    let archive_command = matches!(cmd, "compare-anneal" | "recheck-lean" | "replay-lean");
    if !forward && !archive_command && !matches!(cmd, "inspect" | "batch" | "to-rust") {
        return Err(usage("unknown command"));
    }
    for key in &flags {
        let ok = match key.as_str() {
            "out" => cmd != "inspect" && !archive_command,
            "archive" | "receipt-sha256" => archive_command,
            "require-all" => cmd == "batch",
            "name" => !matches!(cmd, "inspect" | "batch"),
            "crate" | "edition" => forward || cmd == "to-rust",
            "core-only" => forward && flags.contains("crate"),
            "portable-abort" => {
                cmd == "to-rust"
                    && flags.contains("crate")
                    && workspace.is_none()
                    && dependencies.is_empty()
                    && formal_mode(&flags, library.is_some())?.is_none()
            }
            "restore-rattle" => {
                forward
                    && flags.contains("crate")
                    && !flags.contains("total")
                    && !flags.contains("edition")
            }
            "library" => cmd == "to-rust",
            "workspace-root" => (forward || cmd == "to-rust") && flags.contains("crate"),
            "workspace-links" | "workspace-define" => {
                cmd == "to-rust" && workspace.is_some() && flags.contains("crate")
            }
            "total" => forward || cmd == "batch",
            "function" => {
                forward
                    || archive_command
                    || (cmd == "to-rust"
                        && flags.contains("crate")
                        && flags.contains("emit-anneal"))
            }
            "anneal" | "require-anneal" | "preserve-anneal" => forward,
            "verify-anneal" | "all-functions" => {
                cmd == "to-rust" && flags.contains("crate") && flags.contains("emit-anneal")
            }
            "restore-anneal" | "emit-anneal" | "preserve-rattle" => cmd == "to-rust",
            _ => cmd == "verify",
        };
        if !ok {
            return Err(usage(format!("--{key} does not apply to {cmd}")));
        }
    }
    let whole = flags.contains("crate");
    if workspace.is_some()
        && (!dependencies.is_empty()
            || edition.is_some()
            || library.is_some()
            || [
                "anneal",
                "require-anneal",
                "preserve-anneal",
                "restore-rattle",
                "function",
            ]
            .iter()
            .any(|key| flags.contains(*key))
            || formal_mode(&flags, false)?.is_some())
    {
        return Err(usage(
            "--workspace-root reads its own dependencies and editions and cannot be combined with formal import, export or function selection",
        ));
    }
    let native = cmd == "to-rust" && whole && flags.contains("emit-anneal");
    if native {
        formal_mode(&flags, library.is_some())?;
        if function.is_some() == flags.contains("all-functions") || edition.is_some() {
            return Err(usage(
                "--crate --emit-anneal requires either --function or --all-functions and the default 2024 edition",
            ));
        }
    }
    if !dependencies.is_empty()
        && (!whole || cmd != "to-rust" || formal_mode(&flags, library.is_some())?.is_some())
    {
        return Err(usage(
            "--dependency requires to-rust --crate without formal export flags",
        ));
    }
    if edition.is_some() && !whole {
        return Err(usage("--edition requires --crate"));
    }
    if whole
        && !native
        && ["library", "function", "emit-anneal"]
            .iter()
            .any(|key| flags.contains(*key))
    {
        return Err(usage(
            "--crate requires one target without function selection, linked library or spec synthesis",
        ));
    }
    if flags.contains("restore-rattle")
        && ["anneal", "require-anneal", "preserve-anneal"]
            .iter()
            .any(|key| flags.contains(*key))
    {
        return Err(usage("--restore-rattle cannot add an Anneal bundle"));
    }
    if whole
        && flags.contains("restore-anneal")
        && (flags.contains("preserve-rattle") || edition.is_some())
    {
        return Err(usage(
            "--crate --restore-anneal includes Rattle sources and recovers the original edition",
        ));
    }
    if cmd == "inspect" {
        require_path("input", &input)?;
        return emit(&project::inspect(&input)?);
    }
    if archive_command {
        let function = function
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| usage("missing --function"))?;
        let archive = archive
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or_else(|| usage("missing --archive"))?;
        let receipt = receipt_sha256
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| usage("missing --receipt-sha256"))?;
        return match cmd {
            "recheck-lean" => emit(&anneal::recheck_native(
                &input,
                &name,
                function,
                archive,
                receipt,
                &lean_toolchain(cmd)?,
            )?),
            "replay-lean" => emit(&anneal::replay_native(
                &input,
                &name,
                function,
                archive,
                receipt,
                &lean_toolchain(cmd)?,
            )?),
            _ => emit(&anneal::compare_native(
                &input, &name, function, archive, receipt,
            )?),
        };
    }
    let output = output.ok_or_else(|| usage("missing --out"))?;
    require_path("input", &input)?;
    for (argument, path) in [
        ("--library", &library),
        ("--anneal", &proof),
        ("--workspace-root", &workspace),
        ("--rattle-root", &root),
        ("--repository-cache", &cache),
    ] {
        if let Some(path) = path.as_deref().filter(|path| !path.as_os_str().is_empty()) {
            require_path(argument, path)?;
        }
    }
    for path in dependencies.values() {
        require_path("--dependency", path)?;
    }
    if std::fs::symlink_metadata(&output).is_ok() {
        return Err(Diagnostic::new("output", "output must be a new directory"));
    }
    if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
        require_path("the parent of --out", parent)?;
    }
    if cmd == "batch" {
        let run = if flags.contains("require-all") {
            crabsden::batch::require_all
        } else {
            crabsden::batch::migrate
        };
        return emit(&run(&input, &output, flags.contains("total"))?);
    }
    let package = if forward {
        let package = if let Some(workspace) = workspace {
            crabsden::crate_target::to_rattle_workspace(
                &input,
                &workspace,
                flags.contains("name").then_some(name.as_str()),
                flags.contains("total"),
                flags.contains("core-only"),
            )?
        } else if flags.contains("restore-rattle") {
            crabsden::crate_target::restore_rattle(
                &input,
                flags.contains("name").then_some(name.as_str()),
                flags.contains("core-only"),
            )?
        } else if whole {
            crabsden::crate_target::with_anneal(
                &input,
                &name,
                flags.contains("total"),
                edition.as_deref(),
                flags.contains("core-only"),
                proof.as_deref(),
            )?
        } else {
            project::convert(
                &input,
                &name,
                function.as_deref(),
                flags.contains("total"),
                proof.as_deref(),
            )?
        };
        if flags.contains("require-anneal") && package.report().anneal.is_none() {
            return Err(Diagnostic::new(
                "missing-contract",
                "no matching Anneal request. Supply --anneal and select the proved function",
            ));
        }
        let package = if flags.contains("preserve-anneal") {
            package.preserve_anneal()?
        } else {
            package
        };
        if cmd == "verify" {
            checks::verify(
                package,
                &checks::Toolchain {
                    root: root.ok_or_else(|| usage("missing --rattle-root"))?,
                    repository_cache: cache,
                    use_records: flags.contains("use-records"),
                },
            )?
        } else {
            package
        }
    } else if let Some(workspace) = workspace {
        crabsden::crate_target::from_workspace_configured(
            &input,
            &workspace,
            flags.contains("name").then_some(name.as_str()),
            crabsden::crate_target::WorkspaceOptions {
                source_links: flags.contains("workspace-links"),
            },
            &defines,
        )?
    } else if native {
        match (function.as_deref(), flags.contains("verify-anneal")) {
            (Some(f), true) => anneal::verify_native(&input, &name, f, &native_toolchain()?)?,
            (Some(f), false) => anneal::emit_native(&input, &name, f)?,
            (None, true) => anneal::verify_native_all(&input, &name, &native_toolchain()?)?,
            (None, false) => anneal::emit_native_all(&input, &name)?,
        }
    } else if !dependencies.is_empty() {
        crabsden::crate_target::with_dependencies(&input, &name, edition.as_deref(), &dependencies)?
    } else if whole && flags.contains("restore-anneal") {
        crabsden::crate_target::restore_anneal(
            &input,
            flags.contains("name").then_some(name.as_str()),
        )?
    } else if whole && flags.contains("preserve-rattle") {
        crabsden::crate_target::preserve_rattle(&input, &name, edition.as_deref())?
    } else if whole && flags.contains("portable-abort") {
        crabsden::crate_target::to_rust_with_portable_abort(&input, &name, edition.as_deref())?
    } else if whole {
        crabsden::crate_target::to_rust(&input, &name, edition.as_deref())?
    } else if let Some(mode) = formal_mode(&flags, library.is_some())? {
        checks::compile(anneal::project_rattle(&input, &name, mode)?)?
    } else {
        let path = project::entry(&input, "rt")?;
        let text = project::read_source(&path)?;
        checks::compile(match library {
            Some(lib) => crabsden::to_rust_program(
                &text,
                &project::read_source(&project::entry(&lib, "rt")?)?,
                &name,
            )?,
            None => to_rust(&text, &name)?,
        })?
    };
    package.publish(&output)?;
    emit(package.report())
}

fn formal_mode(flags: &BTreeSet<String>, linked: bool) -> Result<Option<Export>> {
    let mut modes = [
        ("restore-anneal", Export::RestoreAnneal),
        ("emit-anneal", Export::EmitAnneal),
        ("preserve-rattle", Export::PreserveRattle),
    ]
    .into_iter()
    .filter(|(flag, _)| flags.contains(*flag));
    let first = modes.next();
    if modes.next().is_some() || (linked && first.is_some()) {
        return Err(usage(
            "choose one formal export mode with a single library package",
        ));
    }
    Ok(first.map(|(_, mode)| mode))
}

fn emit(value: &impl serde::Serialize) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|error| Diagnostic::new("json", error.to_string()))?;
    println!("{text}");
    Ok(())
}

fn main() -> std::process::ExitCode {
    // Long method chains and nested types recurse without delimiters, so the
    // nesting limit cannot bound them. Pages are committed only when touched.
    let result = std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(run)
        .map_err(|error| Diagnostic::new("io", error.to_string()))
        .and_then(|worker| {
            worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
    if let Err(error) = result {
        eprintln!(
            "{}",
            serde_json::to_string(&error).expect("serializable diagnostic")
        );
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
