//! Check newly generated code in isolated build directories. The toolchain and
//! upstream checkout must be trusted. No migrated Cargo manifest is executed.
mod linux_tcp;
use crate::{
    Diagnostic, Result,
    crate_target::unix,
    package::{Check, Goal, Package, digest, io},
};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn build_error(kind: &'static str, text: &[u8]) -> Diagnostic {
    let output = String::from_utf8_lossy(text);
    let primary = output
        .lines()
        .find(|line| line.starts_with("error:") || line.starts_with("error["))
        .or_else(|| output.lines().find(|line| line.starts_with("ERROR:")))
        .unwrap_or("compiler exited unsuccessfully");
    let clean: String = primary
        .chars()
        .filter(|c| !c.is_control())
        .take(400)
        .collect();
    if kind == "rattle-build"
        && let Some(symbol) = clean
            .strip_prefix("error: `")
            .and_then(|s| s.strip_suffix("` has goals that its tactic doesn't prove"))
        && !symbol.is_empty()
        && ![
            "out of memory",
            "timed out",
            "resource exhausted",
            "internal error",
            "compiler bug",
            "killed by signal",
        ]
        .iter()
        .any(|issue| output.to_ascii_lowercase().contains(issue))
        && let Some(goal) = output
            .lines()
            .flat_map(str::split_whitespace)
            .find(|token| {
                token.strip_prefix(symbol).is_some_and(|suffix| {
                    suffix == "-returns-goal"
                        || (suffix.starts_with("-returns-clause-") && suffix.ends_with("-goal"))
                }) && token.len() < 180
                    && token
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            })
    {
        return Diagnostic::new("rattle-postcondition", format!("{clean} ({goal})"));
    }
    Diagnostic::new(kind, clean)
}

// Bazel emits read-only directories. Restore directory permissions only
// inside this invocation's private scratch tree, after the batch server exits.
// Never change files or follow links into a workspace or repository cache.
fn clean_build(temp: tempfile::TempDir) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut pending = vec![temp.path().to_owned()];
        while let Some(dir) = pending.pop() {
            let meta = fs::symlink_metadata(&dir).map_err(io)?;
            if !meta.is_dir() {
                continue;
            }
            let mode = meta.permissions().mode();
            if mode & 0o700 != 0o700 {
                fs::set_permissions(&dir, fs::Permissions::from_mode(mode | 0o700)).map_err(io)?;
            }
            pending.extend(subdirs(&dir)?);
        }
    }
    temp.close().map_err(io)
}

fn rustc(directory: &Path) -> Command {
    let mut cmd = Command::new("rustc");
    cmd.current_dir(directory)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env_remove("RUSTC_BOOTSTRAP");
    cmd
}

fn extern_arg(name: &str, library: &Path) -> OsString {
    let mut arg = OsString::from(format!("{name}="));
    arg.push(library);
    arg
}

fn bindings(artifacts: &Path, direct: &[String]) -> Vec<OsString> {
    direct
        .iter()
        .map(|name| extern_arg(name, &artifacts.join(format!("lib{name}.rlib"))))
        .collect()
}

// Cargo may run build scripts in the pinned dependency closure. Keep its
// inputs and working directory entirely separate from the migrated tree.
// In particular, never pass through an input manifest or rustc wrapper.
fn build_unix(artifacts: &Path, adapter: &unix::Adapter, cross: Option<&Path>) -> Result<PathBuf> {
    if !cfg!(unix) && cross.is_none() {
        return Err(Diagnostic::new(
            "unix-runtime",
            "file operations need a Unix target",
        ));
    }
    let dir = artifacts.join("runtime");
    for &(path, body) in adapter.files {
        let output = dir.join(path);
        fs::create_dir_all(output.parent().expect("fixed adapter path")).map_err(io)?;
        fs::write(output, body).map_err(io)?;
    }
    fs::write(dir.join("Cargo.lock"), adapter.lock).map_err(io)?;
    let mut cargo = Command::new("cargo");
    cargo.current_dir(&dir).env_clear();
    for key in [
        "PATH",
        "HOME",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "TMPDIR",
        "SDKROOT",
        "DEVELOPER_DIR",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cargo.env(key, value);
        }
    }
    cargo.arg("build");
    if let Some(linker) = cross {
        // Do not cross-compile host build scripts.
        cargo
            .args(["--target", linux_tcp::MUSL])
            .env("CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER", linker);
    }
    let result = cargo
        .env("RUSTUP_TOOLCHAIN", "stable")
        .args([
            "--lib",
            "--locked",
            "--offline",
            "--target-dir",
            "target",
            "--message-format=json-render-diagnostics",
        ])
        .output()
        .map_err(io)?;
    if !result.status.success() {
        let error = build_error("unix-runtime", &result.stderr);
        return Err(Diagnostic::new(
            "unix-runtime",
            format!(
                "cannot build locked Unix adapter offline. Run cargo fetch --locked --manifest-path {} in a trusted Crabsden checkout. {}",
                adapter.cache_manifest, error.message
            ),
        ));
    }
    // Cargo layouts vary by release. Collect only rlibs from the private
    // build, using Cargo's artifact messages instead of guessing paths.
    let invalid = || Diagnostic::new("unix-runtime", "missing or invalid adapter artifact");
    let target = dir.join("target").canonicalize().map_err(io)?;
    let libs = dir.join("rlibs");
    fs::create_dir(&libs).map_err(io)?;
    for line in result
        .stdout
        .split(|&b| b == b'\n')
        .filter(|line| !line.is_empty())
    {
        let value: serde_json::Value = serde_json::from_slice(line).map_err(|_| invalid())?;
        if value["reason"] != "compiler-artifact" {
            continue;
        }
        for file in value["filenames"].as_array().ok_or_else(invalid)? {
            let path = Path::new(file.as_str().ok_or_else(invalid)?);
            if path.extension().is_none_or(|ext| ext != "rlib") {
                continue;
            }
            let canonical = path.canonicalize().map_err(io)?;
            if !canonical.starts_with(&target) || !path.is_file() {
                return Err(invalid());
            }
            if cross.is_some() && !canonical.starts_with(target.join(linux_tcp::MUSL)) {
                // Cargo may also report host dependencies of build scripts.
                continue;
            }
            fs::hard_link(path, libs.join(path.file_name().ok_or_else(invalid)?)).map_err(io)?;
        }
    }
    if !libs.join("libcrabsden_unix.rlib").is_file() {
        return Err(invalid());
    }
    Ok(libs)
}

struct RustTarget<'a> {
    name: &'a str,
    edition: &'a str,
    source: &'a str,
    binary: bool,
    unix_runtime: bool,
    cross: Option<&'a Path>,
}

impl RustTarget<'_> {
    fn check(
        &self,
        directory: &Path,
        product: &Path,
        externs: &[OsString],
        runtime: Option<&Path>,
    ) -> Result<()> {
        // A normal compilation drops test-only bodies. Compile and link a
        // separate harness with the same dependencies, but never execute it.
        for tests in [false, true] {
            let mut command = rustc(directory);
            if let Some(linker) = self.cross {
                command
                    .args(["--target", linux_tcp::MUSL, "-C"])
                    .arg(extern_arg("linker", linker));
            }
            let (code, output) = if tests {
                command.arg("--test");
                ("rustc-test", product.with_extension("tests"))
            } else {
                command.args(["--crate-type", if self.binary { "bin" } else { "lib" }]);
                ("rustc", product.to_owned())
            };
            if !externs.is_empty() {
                // Only --extern enters the crate namespace. The dependency
                // search path lets rustc resolve private rlib metadata.
                let mut search = OsString::from("dependency=");
                search.push(product.parent().expect("private artifact directory"));
                command.arg("-L").arg(search);
            }
            for binding in externs {
                command.arg("--extern").arg(binding);
            }
            if let Some(runtime) = runtime {
                let mut search = OsString::from("dependency=");
                search.push(runtime);
                command.arg("-L").arg(search);
                if self.unix_runtime {
                    command.arg("--extern").arg(extern_arg(
                        unix::NAME,
                        &runtime.join("libcrabsden_unix.rlib"),
                    ));
                }
            }
            let result = command
                .args([
                    "--edition",
                    self.edition,
                    "--crate-name",
                    self.name,
                    "--forbid=unsafe_code",
                    "--emit=link",
                    "-C",
                    "overflow-checks=yes",
                    self.source,
                    "-o",
                ])
                .arg(&output)
                .output()
                .map_err(io)?;
            if !result.status.success() {
                return Err(build_error(code, &result.stderr));
            }
            let meta = fs::symlink_metadata(output).map_err(io)?;
            if !meta.is_file() || meta.len() == 0 {
                return Err(Diagnostic::new(code, "missing or empty compiler output"));
            }
        }
        Ok(())
    }
}

/// Require stock stable rustc to link every library, binary and test harness.
/// This includes single-source and linked-library conversions. Never run them.
pub fn compile(package: Package) -> Result<Package> {
    compile_projection(package, None)
}

pub(crate) fn compile_test(package: Package, function: &str) -> Result<Package> {
    compile_projection(package, Some(function))
}

fn compile_projection(mut package: Package, selected_test: Option<&str>) -> Result<Package> {
    if package.report.goal != Goal::Rust {
        return Err(Diagnostic::new("direction", "expected a Rust projection"));
    }
    let target = package.report.crate_target.as_ref();
    let harness = if let Some(function) = selected_test {
        let invalid = || {
            Diagnostic::new(
                "test-function",
                "expected a single selected test in a standalone library",
            )
        };
        let rust = package.file("src/lib.rs").ok_or_else(invalid)?;
        let file = crate::forward::parse(rust)?;
        let mut tests = file.items.iter().filter_map(|item| match item {
            syn::Item::Fn(f) if crate::forward::is_test(f) => {
                Some(crate::forward::name(&f.sig.ident))
            }
            _ => None,
        });
        if target.is_some()
            || package.file("src/main.rs").is_some()
            || package.report.functions.iter().any(|name| name == "main")
            || tests.next().as_deref() != Some(function)
            || tests.next().is_some()
        {
            return Err(invalid());
        }
        Some((function, digest(rust)))
    } else {
        None
    };
    let libraries = target.map(|t| t.library_order()).transpose()?;
    let dir = tempfile::tempdir().map_err(io)?;
    package.stage(dir.path())?;
    let artifacts = tempfile::tempdir().map_err(io)?;
    let version = rustc(dir.path()).arg("--version").output().map_err(io)?;
    let compiler = String::from_utf8_lossy(&version.stdout).trim().to_owned();
    if !version.status.success()
        || !compiler.starts_with("rustc ")
        || compiler.contains("nightly")
        || compiler.contains("beta")
        || compiler.contains("-dev")
    {
        return Err(Diagnostic::new("compiler", "a stable rustc is required"));
    }
    let linux = target
        .filter(|t| linux_tcp::required(t))
        .map(|_| linux_tcp::Target::detect(dir.path()))
        .transpose()?;
    let cross = linux.as_ref().and_then(|t| t.linker.as_deref());
    let runtime = target
        .and_then(unix::adapter)
        .map(|adapter| build_unix(artifacts.path(), adapter, cross))
        .transpose()?;
    let mut externs = Vec::new();
    if let (Some(target), Some(libraries)) = (target, libraries) {
        for name in libraries {
            let dep = &target.dependencies[name];
            crate::package::valid_name(name)?;
            let source = format!("deps/{name}/src/lib.rs");
            if name == package.report.name
                || dep.binary
                || !dep.dependencies.is_empty()
                || package.file(&source).is_none()
            {
                return Err(Diagnostic::new(
                    "crate-dependency",
                    "expected a distinctly named library with a projected source root",
                ));
            }
            let product = artifacts.path().join(format!("lib{name}.rlib"));
            let direct = bindings(artifacts.path(), &dep.direct_dependencies);
            RustTarget {
                name,
                edition: &dep.edition,
                source: &source,
                binary: false,
                unix_runtime: dep.unix_runtime,
                cross,
            }
            .check(dir.path(), &product, &direct, runtime.as_deref())
            .map_err(|mut error| {
                error.message = format!("dependency {name}: {}", error.message);
                error
            })?;
        }
        externs = bindings(artifacts.path(), &target.direct_dependencies);
    }
    for (source, binary, filename) in [
        ("src/lib.rs", false, "lib-checked.rlib"),
        ("src/main.rs", true, "checked-bin"),
    ] {
        if target.is_some_and(|t| t.binary != binary) {
            continue;
        }
        if package.file(source).is_none() {
            if target.is_some() {
                return Err(Diagnostic::new("rustc", "missing crate target root"));
            }
            continue;
        }
        let product = artifacts.path().join(filename);
        RustTarget {
            name: &package.report.name,
            edition: target.map_or("2024", |t| &t.edition),
            source,
            binary,
            unix_runtime: target.is_some_and(|t| t.unix_runtime),
            cross,
        }
        .check(dir.path(), &product, &externs, runtime.as_deref())?;
        if !binary && target.is_none() {
            // Legacy --library projects the binary and same-named library
            // together, without a crate target report.
            externs.push(extern_arg(&package.report.name, &product));
        }
    }
    if let Some((function, rust_sha256)) = harness {
        package.report.test_harness = Some(crate::package::TestHarness {
            function: function.to_owned(),
            compiler: compiler.clone(),
            rust_sha256,
            theorem_sha256: None,
        });
    }
    if let (Some(target), Some(linux)) = (&mut package.report.crate_target, linux) {
        if unix::uses_transfer(target) {
            package.report.obligations.push(format!(
                "The pipe transfer projection was compiled for {} without execution. Check tee and splice behavior on the intended Linux kernel.",
                linux.triple
            ));
        } else {
            package.report.obligations.push(format!(
                "The Linux TCP projection and test harnesses were compiled for {} without execution. Check socket behavior on the intended Linux kernel.",
                linux.triple
            ));
        }
        target.rust_target = Some(linux.triple);
    }
    package.report.check = Check::RustCompiled { compiler };
    Ok(package)
}

/// A trusted Rattle source tree with a bootstrap compiler and Bazel in PATH.
/// Checked library records are opt-in, never selected after a failed proof.
#[derive(Debug)]
pub struct Toolchain {
    pub root: PathBuf,
    pub repository_cache: Option<PathBuf>,
    pub use_records: bool,
}

fn subdirs(path: &Path) -> Result<Vec<PathBuf>> {
    let mut result = vec![];
    for e in fs::read_dir(path).map_err(io)? {
        let e = e.map_err(io)?;
        if e.file_type().map_err(io)?.is_dir() {
            result.push(e.path());
        }
    }
    Ok(result)
}

// Only accept the exact artifact of this fresh package, never a workspace
// bazel-bin link which can outlive a failed build.
fn proof_artifact(root: &Path, package: &str, name: &str, extension: &str) -> Result<String> {
    let mut matched = None;
    for base in subdirs(root)? {
        let out = base.join("execroot/_main/bazel-out");
        if !out.is_dir() {
            continue;
        }
        for cfg in subdirs(&out)? {
            let proof = cfg
                .join("bin")
                .join(package)
                .join(format!("{name}.{extension}"));
            if proof.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
                let bytes = fs::read(proof).map_err(io)?;
                if bytes.is_empty() || matched.replace(digest(bytes)).is_some() {
                    return Err(Diagnostic::new(
                        "artifact",
                        "empty or ambiguous proof artifact",
                    ));
                }
            }
        }
    }
    matched.ok_or_else(|| {
        Diagnostic::new(
            "artifact",
            format!("no {extension} for this package in the fresh output root"),
        )
    })
}

fn theorem(root: &Path, package: &str, name: &str) -> Result<String> {
    proof_artifact(root, package, name, "theorem")
}

// A verdict or theorem for the entry point is insufficient evidence for
// a multi-package result. Require the exact output of every library too.
fn graph_evidence(root: &Path, label: &str, package: &mut Package) -> Result<String> {
    let mut extension = "theorem";
    if let Some(harness) = &mut package.report.test_harness {
        harness.theorem_sha256 = Some(theorem(
            root,
            label,
            &format!("{}.tests", package.report.name),
        )?);
    }
    if let Some(target) = &mut package.report.crate_target {
        if target.binary {
            extension = "verdict";
        }
        for (name, library) in &mut target.dependencies {
            library.theorem_sha256 = Some(
                theorem(root, &format!("{label}/deps/{name}"), name).map_err(|mut err| {
                    err.message = format!("dependency {name}: {}", err.message);
                    err
                })?,
            );
        }
    }
    proof_artifact(root, label, &package.report.name, extension)
}

/// Check a library theorem or a linked binary verdict with proofs enabled.
pub fn verify(mut package: Package, tools: &Toolchain) -> Result<Package> {
    if package.report.goal == Goal::Rust {
        return Err(Diagnostic::new("direction", "expected a Rattle package"));
    }
    let upstream = tools.root.canonicalize().map_err(io)?;
    let compiler = upstream.join("build/rattle");
    if !upstream.join("bazel/rules.bzl").is_file() || !compiler.is_file() {
        return Err(Diagnostic::new(
            "toolchain",
            "expected a Rattle source tree with build/rattle",
        ));
    }
    let compiler_hash = digest(fs::read(&compiler).map_err(io)?);
    let stage = tempfile::Builder::new()
        .prefix("rr_")
        .tempdir_in(&upstream)
        .map_err(io)?;
    package.stage(stage.path())?;
    let label = stage
        .path()
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or_else(|| Diagnostic::new("label", "invalid temporary package name"))?;
    let temp = tempfile::tempdir().map_err(io)?;
    let outputs = temp.path().join("outputs");
    let mut cmd = Command::new("bazel");
    cmd.current_dir(&upstream)
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .args([
            "--ignore_all_rc_files",
            "--batch",
            "--host_jvm_args=-Xmx720m",
        ])
        .arg(format!("--output_user_root={}", outputs.display()))
        .args([
            "build",
            "--jobs=2",
            "--//bazel:rattle=//:bootstrapped",
            "--incompatible_strict_action_env",
            "--sandbox_default_allow_network=false",
            "--spawn_strategy=sandboxed",
            "--nokeep_going",
            "--disk_cache=",
            "--remote_cache=",
            "--remote_executor=",
            "--symlink_prefix=/",
            "--@rules_rust//rust/toolchain/channel=nightly",
        ]);
    if let Some(cache) = &tools.repository_cache {
        cmd.arg(format!(
            "--repository_cache={}",
            cache.canonicalize().map_err(io)?.display()
        ));
    }
    if tools.use_records {
        if !upstream.join("build/checked").is_dir() {
            return Err(Diagnostic::new(
                "records",
                "missing checked library records",
            ));
        }
        cmd.args(["--define", "checked=take"]);
    }
    let binary = package
        .report
        .crate_target
        .as_ref()
        .is_some_and(|target| target.binary);
    if let Some(target) = &package.report.crate_target {
        for name in target.dependencies.keys() {
            cmd.arg(format!("//{label}/deps/{name}:{name}"));
        }
    }
    let result = cmd
        .arg(format!("//{label}:{}", package.report.name))
        .output()
        .map_err(io)
        .and_then(|out| {
            if !out.status.success() {
                return Err(build_error("rattle-build", &out.stderr));
            }
            graph_evidence(&outputs, label, &mut package)
        });
    clean_build(temp)?;
    let proof = result?;
    if digest(fs::read(&compiler).map_err(io)?) != compiler_hash {
        return Err(Diagnostic::new(
            "toolchain",
            "compiler changed during verification",
        ));
    }
    for (path, expected) in &package.report.artifacts {
        if digest(fs::read(stage.path().join(path)).map_err(io)?) != *expected {
            return Err(Diagnostic::new(
                "changed",
                "generated input changed during verification",
            ));
        }
    }
    stage.close().map_err(io)?;
    package.report.check = if binary {
        Check::ProgramVerified {
            verdict_sha256: proof,
            compiler_sha256: compiler_hash,
            checked_records: tools.use_records,
        }
    } else {
        Check::LibraryVerified {
            theorem_sha256: proof,
            compiler_sha256: compiler_hash,
            checked_records: tools.use_records,
        }
    };
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crate_target::{SourceReport, TargetReport};

    fn linked(root: &str, dependencies: &[(&str, &str, &str)]) -> Package {
        let report = |binary, edition: &str| TargetReport {
            root: if binary { "src/main.rt" } else { "src/lib.rs" }.into(),
            binary,
            edition: edition.into(),
            files: Default::default(),
            dependencies: Default::default(),
            direct_dependencies: Vec::new(),
            unix_runtime: false,
            rust_target: None,
            round_trip_compiler: None,
            manifest_sha256: None,
            workspace_manifest_sha256: None,
            theorem_sha256: None,
        };
        let mut package = Package::new("example", Goal::Rust, root).unwrap();
        package.add("src/main.rs", root.into());
        let mut target = report(true, "2024");
        for &(name, edition, source) in dependencies {
            target.direct_dependencies.push(name.to_owned());
            target
                .dependencies
                .insert(name.into(), Box::new(report(false, edition)));
            package.add(&format!("deps/{name}/src/lib.rs"), source.into());
        }
        package.report.crate_target = Some(target);
        package
    }

    #[test]
    fn root_and_harness_link_independent_libraries_with_their_own_editions() {
        let package = linked(
            "fn main() { let _ = earlier::r#gen(); } #[test] fn check() { assert_eq!(other::value(), 8); }",
            &[
                (
                    "earlier",
                    "2021",
                    "pub fn gen() -> u8 { 7 } #[test] fn never_run() { panic!() }",
                ),
                ("other", "2024", "pub fn value() -> u8 { 9 }"),
            ],
        );
        let checked = compile(package).unwrap();
        assert!(matches!(checked.report().check, Check::RustCompiled { .. }));
        let report = serde_json::to_value(checked.report()).unwrap();
        assert!(report["crate_target"].get("rust_target").is_none());
    }

    #[test]
    #[cfg_attr(
        not(all(target_os = "linux", target_arch = "x86_64")),
        ignore = "requires the stable x86_64-unknown-linux-musl target"
    )]
    fn linux_tcp_compiles_the_adapter_root_dependencies_and_harnesses_together() {
        let mut package = linked(
            r#"
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            compile_error!("wrong root target");
            fn main() {
                let _ = crabsden_unix::getsockopt_quickack as fn(&std::net::TcpStream,u32,u32,&mut [u8],&mut [u8]) -> isize;
                helper::call();
            }
            #[test] fn never_run() { main(); panic!() }
            "#,
            &[(
                "helper",
                "2024",
                r#"
            pub fn call() {}
            #[cfg(all(test, not(all(target_os = "linux", target_arch = "x86_64"))))]
            compile_error!("wrong dependency harness target");
            "#,
            )],
        );
        let root = package.report.crate_target.as_mut().unwrap();
        root.unix_runtime = true;
        root.files.insert(
            "src/main.rt".into(),
            SourceReport {
                borrowed_tcp_calls: Some(1),
                linux_tcp_required: true,
                ..SourceReport::default()
            },
        );
        let checked = compile(package).unwrap();
        let report = checked.report();
        let triple = report
            .crate_target
            .as_ref()
            .unwrap()
            .rust_target
            .as_deref()
            .unwrap();
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert!(triple.starts_with("x86_64-unknown-linux-"));
        } else {
            assert_eq!(triple, linux_tcp::MUSL);
        }
        assert!(
            report
                .obligations
                .iter()
                .any(|message| message.contains(triple))
        );
        assert!(matches!(report.check, Check::RustCompiled { .. }));
    }

    #[test]
    #[cfg_attr(
        not(all(target_os = "linux", target_arch = "x86_64")),
        ignore = "requires the stable x86_64-unknown-linux-musl target"
    )]
    fn linux_tcp_in_a_dependency_still_requires_a_valid_linux_test_harness() {
        let mut package = linked(
            "fn main() {}",
            &[(
                "dep",
                "2024",
                r#"#[cfg(all(test,target_os="linux",target_arch="x86_64"))] compile_error!("checked Linux harness");"#,
            )],
        );
        let root = package.report.crate_target.as_mut().unwrap();
        let source = SourceReport {
            borrowed_tcp_calls: Some(1),
            ..SourceReport::default()
        };
        assert!(
            serde_json::to_value(&source)
                .unwrap()
                .get("linux_tcp_required")
                .is_none()
        );
        root.dependencies
            .get_mut("dep")
            .unwrap()
            .files
            .insert("src/lib.rt".into(), source);
        assert!(!linux_tcp::required(root));
        root.dependencies
            .get_mut("dep")
            .unwrap()
            .files
            .get_mut("src/lib.rt")
            .unwrap()
            .linux_tcp_required = true;
        assert!(linux_tcp::required(root));
        let err = compile(package).unwrap_err();
        assert_eq!(err.code, "rustc-test");
        assert!(err.message.contains("checked Linux harness"));
    }

    #[test]
    fn a_dependency_test_must_link_even_if_the_root_never_calls_it() {
        let package = linked(
            "fn main() {}",
            &[(
                "broken",
                "2024",
                "#[test] fn check() { let _: u8 = false; }",
            )],
        );
        let error = compile(package).unwrap_err();
        assert_eq!(error.code, "rustc-test");
        assert!(error.message.contains("dependency broken"));
    }

    #[test]
    fn dependencies_cannot_share_the_root_name_or_import_siblings() {
        let collision = linked("fn main() {}", &[("example", "2024", "")]);
        assert_eq!(compile(collision).unwrap_err().code, "crate-dependency");
        let siblings = linked(
            "fn main() {}",
            &[
                ("first", "2024", "pub fn call() {}"),
                ("second", "2024", "pub fn check() { first::call(); }"),
            ],
        );
        let error = compile(siblings).unwrap_err();
        assert_eq!(error.code, "rustc");
        assert!(error.message.contains("dependency second"));
    }

    #[test]
    fn classify_only_specific_failed_goals_as_postconditions() {
        let diagnostic=build_error("rattle-build",b"ERROR: build failed\nerror: `check` has goals that its tactic doesn't prove\ncheck-returns-clause-value-goal\n");
        assert_eq!(diagnostic.code, "rattle-postcondition");
        let native = "error: `increment` has goals that its tactic doesn't prove\n    goal returns, line 7 : expression\n    from target use increment-returns-goal\n";
        assert_eq!(
            build_error("rattle-build", native.as_bytes()).code,
            "rattle-postcondition"
        );
        for invalid in [
            native.replace("increment-returns", "unrelated-returns"),
            format!("{native}out of memory"),
        ] {
            assert_eq!(
                build_error("rattle-build", invalid.as_bytes()).code,
                "rattle-build"
            );
        }
        assert_eq!(
            build_error(
                "rattle-build",
                b"ERROR: compiler missing\ncheck-returns-clause-value-goal"
            )
            .code,
            "rattle-build"
        );
        assert_eq!(
            build_error(
                "rattle-build",
                b"error: `check` has goals that its tactic doesn't prove"
            )
            .code,
            "rattle-build"
        );
    }
    #[test]
    #[cfg(unix)]
    fn cleanup_removes_immutable_output_directories_and_does_not_follow_links() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let outside = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().to_owned();
        let locked = root.join("outputs/readonly");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("temporary"), "work").unwrap();
        fs::write(outside.path().join("shared"), "keep").unwrap();
        symlink(outside.path(), locked.join("cache")).unwrap();
        for path in [&locked, outside.path()] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
        }
        clean_build(scratch).unwrap();
        assert!(!root.exists());
        assert_eq!(
            fs::read_to_string(outside.path().join("shared")).unwrap(),
            "keep"
        );
        assert_eq!(
            fs::metadata(outside.path()).unwrap().permissions().mode() & 0o777,
            0o555
        );
        fs::set_permissions(outside.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn a_root_verdict_needs_a_fresh_theorem_for_every_dependency() {
        let mut package = linked("fn main() {}", &[("a", "2024", ""), ("b", "2024", "")]);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("x/execroot/_main/bazel-out/cfg/bin/pkg");
        fs::create_dir_all(root.join("deps/a")).unwrap();
        fs::create_dir_all(root.join("deps/b")).unwrap();
        fs::write(root.join("example.verdict"), "linked").unwrap();
        fs::write(root.join("deps/a/a.theorem"), "first").unwrap();
        fs::write(root.join("deps/a/b.theorem"), "wrong directory").unwrap();
        fs::write(root.join("deps/b/b.verdict"), "wrong kind").unwrap();
        let err = graph_evidence(dir.path(), "pkg", &mut package).unwrap_err();
        assert_eq!(err.code, "artifact");
        assert!(err.message.contains("dependency b"));
        fs::write(root.join("deps/b/b.theorem"), "second").unwrap();
        assert_eq!(
            graph_evidence(dir.path(), "pkg", &mut package).unwrap(),
            digest("linked")
        );
        let deps = &package.report.crate_target.unwrap().dependencies;
        assert_eq!(deps["a"].theorem_sha256, Some(digest("first")));
        assert_eq!(deps["b"].theorem_sha256, Some(digest("second")));
    }

    #[test]
    fn a_selected_test_requires_both_library_theorems() {
        let mut package = crate::to_rattle(
            "#[test] fn check_flag() { assert!(true); }",
            "probe",
            Some("check_flag"),
            false,
            None,
        )
        .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("x/execroot/_main/bazel-out/cfg/bin/pkg");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("probe.theorem"), "production").unwrap();
        assert!(graph_evidence(tmp.path(), "pkg", &mut package).is_err());
        fs::write(out.join("probe.tests.theorem"), "").unwrap();
        assert!(graph_evidence(tmp.path(), "pkg", &mut package).is_err());
        fs::write(out.join("probe.tests.theorem"), "with-tests").unwrap();
        assert_eq!(
            graph_evidence(tmp.path(), "pkg", &mut package).unwrap(),
            digest("production")
        );
        assert_eq!(
            package.report.test_harness.unwrap().theorem_sha256,
            Some(digest("with-tests"))
        );
    }

    #[test]
    fn only_a_single_nonempty_artifact_for_the_requested_target_counts() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("x/execroot/_main/bazel-out");
        let p = base.join("cfg/bin/pkg");
        fs::create_dir_all(&p).unwrap();
        let lookup = || theorem(dir.path(), "pkg", "m");
        fs::write(p.join("elsewhere.theorem"), "stale").unwrap();
        assert!(lookup().is_err());
        fs::write(p.join("m.theorem"), "").unwrap();
        assert!(lookup().is_err());
        fs::write(p.join("m.theorem"), "theorem").unwrap();
        assert_eq!(lookup().unwrap(), digest("theorem"));
        let binary = || proof_artifact(dir.path(), "pkg", "m", "verdict");
        assert!(binary().is_err());
        fs::write(p.join("m.verdict"), "linked").unwrap();
        assert_eq!(binary().unwrap(), digest("linked"));
        let other = base.join("other/bin/pkg");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("m.theorem"), "other").unwrap();
        assert!(lookup().is_err());
    }
}
