//! Run the explicitly configured verifier on one freshly generated request.
//! Receipt interpretation and the decision to upgrade evidence are separate.
use super::Layout;
use crate::{
    Diagnostic, Result, anneal,
    package::{Check, Package, digest},
};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MAX_RECEIPT: usize = 8 * 1024 * 1024;
const RECEIPT: &str = "receipt.json";

/// Absolute paths to a trusted Anneal installation supplied by the caller.
/// The runner does not discover, download or authenticate these tools.
#[derive(Clone)]
pub struct Toolchain {
    pub cli: PathBuf,
    pub capture: PathBuf,
    pub sysroot: PathBuf,
    pub lean: PathBuf,
}

fn error(message: &'static str) -> Diagnostic {
    Diagnostic::new("anneal-runner", message)
}

pub(super) fn run(
    pkg: &Package,
    tools: &Toolchain,
    layout: &Layout,
    budget: Duration,
) -> Result<Vec<u8>> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Err(error("live Anneal verification requires Linux x86-64"));
    }
    staged_at(pkg, tools, layout, budget)
}

impl Toolchain {
    fn validate(&self) -> Result<()> {
        if !self.sysroot.is_absolute() || !self.sysroot.is_dir() {
            return Err(error("expected an absolute Anneal sysroot directory"));
        }
        for path in [&self.cli, &self.capture, &self.lean] {
            if !executable(path) {
                return Err(error("expected absolute paths to executable Anneal tools"));
            }
        }
        Ok(())
    }

    fn command(&self, dir: &Path) -> Command {
        let mut cmd = Command::new(&self.cli);
        cmd.current_dir(dir)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args(["verify", "--child-timeout-secs", "120", "--capture"])
            .arg(&self.capture)
            .arg("--sysroot")
            .arg(&self.sysroot)
            .arg("--lean")
            .arg(&self.lean)
            .arg("--receipt-out")
            .arg(dir.join(RECEIPT))
            .arg("--request")
            .arg(dir.join("input/request.json"));
        for key in ["HOME", "PATH"] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd
    }
}

fn inputs<'a>(pkg: &'a Package, layout: &'a Layout) -> Result<Vec<(&'a str, &'a str)>> {
    let invalid = || error("expected a complete generated native Anneal request");
    let report = pkg.report();
    let target = report.crate_target.as_ref().ok_or_else(invalid)?;
    let (selected, _) = layout.selected(pkg)?;
    let sources = super::Sources::new(target).map_err(|_| invalid())?;
    if !matches!(report.check, Check::RustCompiled { .. })
        || selected.target != "x86_64-unknown-linux-gnu"
    {
        return Err(invalid());
    }
    // The request can't redirect the verifier to another source tree. Share
    // the generator's exact serialization, including the selected Rust name.
    let expected = super::request(
        &report.name,
        &sources,
        &selected.rust_function,
        &layout.root,
    );
    if pkg.file(&layout.request) != Some(expected.as_str()) {
        return Err(invalid());
    }
    let get = |path: &'a str| {
        let body = pkg.file(path).ok_or_else(invalid)?;
        if body.is_empty() || report.artifacts.get(path) != Some(&digest(body)) {
            return Err(invalid());
        }
        Ok((path, body))
    };
    let mut files = vec![
        // The private request name is constant. Its contents keep the
        // original proof root, which participates in the normalized digest.
        ("request.json", get(&layout.request)?.1),
        get(&layout.spec)?,
        get(&layout.proof)?,
    ];
    for path in sources.paths {
        let body = pkg.file(path).ok_or_else(invalid)?;
        // A declared leaf module can be empty, unlike the root and proof.
        if (path == sources.root && body.is_empty())
            || report.artifacts.get(path) != Some(&digest(body))
        {
            return Err(invalid());
        }
        files.push((path, body));
    }
    Ok(files)
}

pub(super) fn executable(path: &Path) -> bool {
    path.is_absolute()
        && path.metadata().is_ok_and(|meta| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            meta.is_file()
        })
}

pub(super) fn read(dir: &Path, path: &str, limit: usize) -> Result<Vec<u8>> {
    let invalid = || error("missing, oversized or invalid Anneal verification file");
    let file = anneal::open(dir, path)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let meta = file.metadata().map_err(|_| invalid())?;
    if !meta.is_file() || (meta.len() == 0 && limit != 0) || meta.len() > limit as u64 {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(invalid());
        }
    }
    let mut bytes = Vec::new();
    file.take(meta.len() + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.len() as u64 != meta.len() {
        return Err(invalid());
    }
    Ok(bytes)
}

fn verify(command: Command, budget: Duration) -> Result<()> {
    invoke(command, budget, "Anneal verifier")
}

pub(super) fn invoke(mut command: Command, budget: Duration, tool: &str) -> Result<()> {
    let failed = |why: &str| Diagnostic::new("anneal-runner", format!("{tool} {why}"));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|_| failed("could not start"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(failed("failed")),
            Ok(None) if start.elapsed() < budget => std::thread::sleep(Duration::from_millis(25)),
            result => {
                // While the leader is unreaped its PID cannot be reused.
                // Anneal gives its own isolated Linux sandboxes parent-death
                // handling; this group also covers ordinary subprocesses.
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if matches!(result, Ok(None)) {
                    use rustix::process::{Pid, Signal, kill_process_group};
                    let group = Pid::from_child(&child);
                    if group != Pid::INIT {
                        let _ = kill_process_group(group, Signal::KILL);
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(if result.is_err() {
                    "could not be reaped"
                } else {
                    "timed out"
                }));
            }
        }
    }
}

#[cfg(all(test, unix))]
fn staged(pkg: &Package, tools: &Toolchain) -> Result<Vec<u8>> {
    staged_at(pkg, tools, &Layout::new(None), Duration::from_secs(900))
}

fn staged_at(
    pkg: &Package,
    tools: &Toolchain,
    layout: &Layout,
    budget: Duration,
) -> Result<Vec<u8>> {
    tools.validate()?;
    let files = inputs(pkg, layout)?;
    let failed = |_| error("could not stage private Anneal inputs");
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let temp = builder.prefix("anneal-").tempdir().map_err(failed)?;
    let dir = std::path::absolute(temp.path()).map_err(failed)?;
    let input = dir.join("input");
    fs::create_dir(&input).map_err(failed)?;
    for &(name, body) in &files {
        let path = input.join(name);
        fs::create_dir_all(path.parent().expect("validated input path")).map_err(failed)?;
        let mut file = fs::File::create_new(path).map_err(failed)?;
        file.write_all(body.as_bytes()).map_err(failed)?;
    }
    // Anneal limits each child to 120 seconds. Also bound the parent CLI
    // across capture, elaboration and kernel replay.
    verify(tools.command(&dir), budget)?;
    for (name, body) in files {
        if read(&dir, &format!("input/{name}"), body.len())? != body.as_bytes() {
            return Err(error("staged Anneal input changed during verification"));
        }
    }
    let receipt = read(&dir, RECEIPT, MAX_RECEIPT)?;
    temp.close()
        .map_err(|_| error("could not remove private Anneal staging directory"))?;
    Ok(receipt)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    // This local helper emulates process and filesystem outcomes only. Its
    // bytes are deliberately not a receipt the evidence auditor could accept.
    const STUB: &str = r#"
use std::{env, fs, os::unix::fs::{PermissionsExt, symlink}, path::Path};

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    assert_eq!(args.len(), 13);
    for (i, flag) in [(0,"verify"),(1,"--child-timeout-secs"),(2,"120"),(3,"--capture"),
                      (5,"--sysroot"),(7,"--lean"),(9,"--receipt-out"),(11,"--request")] {
        assert_eq!(args[i], flag);
    }
    for i in [4, 6, 8, 10, 12] {
        assert!(Path::new(&args[i]).is_absolute());
    }
    let mode = Path::new(&args[6]).file_name().unwrap().to_str().unwrap();
    if mode == "slow" {
        std::thread::sleep(std::time::Duration::from_secs(3));
        return;
    }
    assert_eq!(fs::metadata(".").unwrap().permissions().mode() & 0o077, 0);
    let receipt = Path::new(&args[10]);
    let request = Path::new(&args[12]);
    assert!(!receipt.exists());
    assert_eq!(request.canonicalize().unwrap(), env::current_dir().unwrap().join("input/request.json"));
    if mode == "second" {
        assert_eq!(fs::read_dir("input").unwrap().count(), 3);
        assert!(fs::read_to_string(request).unwrap().contains("\"anneal_0002\""));
        assert!(!Path::new("input/anneal_0001").exists());
        assert!(fs::read_to_string("input/anneal_0002/Spec.lean").unwrap().contains("rust-path-v1::two"));
        assert!(Path::new("input/anneal_0002/Proof.lean").is_file());
        assert!(Path::new("input/src/lib.rs").is_file());
        return fs::write(receipt,b"indexed").unwrap();
    }
    let tree = mode.starts_with("nested");
    for (path, count) in [(".", 1), ("input", 3), ("input/anneal", 2), ("input/src", if tree { 3 } else { 1 })] {
        assert_eq!(fs::read_dir(path).unwrap().count(), count);
    }
    let mut inputs = vec![request.to_owned(), "input/anneal/Spec.lean".into(), "input/anneal/Proof.lean".into()];
    if tree {
        assert_eq!(fs::read_dir("input/src/a").unwrap().count(), 1);
        inputs.extend(["input/src/lib.rs", "input/src/a.rs", "input/src/a/b.rs"].map(Into::into));
    } else {
        inputs.push(fs::read_dir("input/src").unwrap().next().unwrap().unwrap().path());
    }
    assert!(inputs.iter().all(|p| p.is_file()));
    assert!(!Path::new("input/formal").exists());
    for name in ["RUSTFLAGS", "RUSTC_BOOTSTRAP", "LEAN_PATH", "LD_PRELOAD", "LD_LIBRARY_PATH"] {
        assert!(env::var_os(name).is_none());
    }
    match mode {
        "missing" => return,
        "symlink" => return symlink(request, receipt).unwrap(),
        "directory" => return fs::create_dir(receipt).unwrap(),
        "empty" => return fs::write(receipt, []).unwrap(),
        "oversized" => return fs::File::create(receipt).unwrap().set_len(8 * 1024 * 1024 + 1).unwrap(),
        "parent-link" => {
            fs::rename("input/anneal", "input/other").unwrap();
            symlink("other", "input/anneal").unwrap();
        }
        "nested-change" => fs::write("input/src/a/b.rs", b"mod c;").unwrap(),
        "nested-link" => {
            fs::rename("input/src/a", "input/src/other").unwrap();
            symlink("other", "input/src/a").unwrap();
        }
        "ok" | "failure" | "nested" => (),
        _ => {
            let file = &inputs[mode.parse::<usize>().unwrap()];
            let mut data = fs::read(file).unwrap();
            data[0] ^= 1;
            fs::write(file, data).unwrap();
        }
    }
    fs::write(receipt, b"synthetic bytes\n").unwrap();
    eprintln!("private output {}", request.display());
    if mode == "failure" { std::process::exit(1); }
}
"#;

    fn package(binary: bool) -> Package {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        let (file, name) = if binary {
            ("main", "main")
        } else {
            ("lib", "value")
        };
        fs::write(
            dir.path().join(format!("src/{file}.rt")),
            format!("#[total] fn {name}() -> u8 ensures {{ result ≡ 8 }} {{ 8 }}"),
        )
        .unwrap();
        anneal::emit_native(dir.path(), "sample", name).unwrap()
    }

    #[test]
    fn isolated_invocation_checks_status_files_and_freshness() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let source = path.join("helper.rs");
        let cli = path.join("private verifier $stub");
        fs::write(&source, STUB).unwrap();
        assert!(
            Command::new("rustc")
                .env("RUSTUP_TOOLCHAIN", "stable")
                .args(["--edition=2024", "--forbid=unsafe_code"])
                .arg(source)
                .arg("-o")
                .arg(&cli)
                .status()
                .unwrap()
                .success()
        );
        let tools = |mode: &str| {
            let sysroot = path.join(mode);
            fs::create_dir_all(&sysroot).unwrap();
            Toolchain {
                cli: cli.clone(),
                sysroot,
                capture: cli.clone(),
                lean: cli.clone(),
            }
        };
        let mut pkg = package(false);
        pkg.add(RECEIPT, "stale".into());
        let ok = tools("ok");
        assert_eq!(staged(&pkg, &ok).unwrap(), b"synthetic bytes\n");
        assert_eq!(staged(&package(true), &ok).unwrap(), b"synthetic bytes\n");
        let pair = tempfile::tempdir().unwrap();
        fs::create_dir(pair.path().join("src")).unwrap();
        fs::write(
            pair.path().join("src/lib.rt"),
            "#![total]
             fn one() -> u8 ensures { result ≡ 5 } { 5 }
             fn two() -> u8 ensures { result ≡ 7 } { 7 }",
        )
        .unwrap();
        let mut multi = anneal::emit_native_all(pair.path(), "sample").unwrap();
        let second = Layout::new(Some(1));
        assert_eq!(
            staged_at(&multi, &tools("second"), &second, Duration::from_secs(5)).unwrap(),
            b"indexed"
        );
        assert!(inputs(&multi, &Layout::new(None)).is_err());
        assert!(inputs(&multi, &Layout::new(Some(2))).is_err());
        multi.report.formal.as_mut().unwrap().selected_units[1].proof_root = "../outside".into();
        assert!(inputs(&multi, &second).is_err());
        let tree = tempfile::tempdir().unwrap();
        let src = tree.path().join("src");
        fs::create_dir_all(src.join("a")).unwrap();
        fs::write(src.join("lib.rt"), "pub mod a;").unwrap();
        fs::write(src.join("a.rt"), "pub mod b;").unwrap();
        fs::write(
            src.join("a/b.rt"),
            "#[total] pub fn value() -> u8 ensures { result ≡ 8 } { 8 }",
        )
        .unwrap();
        let mut pkg_tree = anneal::emit_native(tree.path(), "sample", "a::b::value").unwrap();
        assert_eq!(
            staged(&pkg_tree, &tools("nested")).unwrap(),
            b"synthetic bytes\n"
        );
        for mode in ["nested-change", "nested-link"] {
            assert_eq!(
                staged(&pkg_tree, &tools(mode)).unwrap_err().code,
                "anneal-runner"
            );
        }
        let modules = &mut pkg_tree.report.crate_target.as_mut().unwrap().files;
        modules.get_mut("src/a/b.rt").unwrap().output = "src/../other.rs".to_owned();
        assert!(inputs(&pkg_tree, &Layout::new(None)).is_err());
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert!(
                run(&pkg, &ok, &Layout::new(None), Duration::from_secs(5))
                    .unwrap_err()
                    .message
                    .contains("Linux x86-64")
            );
        }
        for mode in [
            "failure",
            "missing",
            "empty",
            "directory",
            "oversized",
            "symlink",
            "parent-link",
            "0",
            "1",
            "2",
            "3",
        ] {
            let err = staged(&pkg, &tools(mode)).unwrap_err();
            assert_eq!(err.code, "anneal-runner");
            assert!(
                !err.message.contains("private") && !err.message.contains('/'),
                "{mode}"
            );
        }
        let err = verify(tools("slow").command(path), Duration::from_millis(50)).unwrap_err();
        assert!(err.message.contains("timed out"));
        let redirected = pkg
            .file("request.json")
            .unwrap()
            .replace("src/lib.rs", "../other.rs");
        pkg.add("request.json", redirected);
        assert!(inputs(&pkg, &Layout::new(None)).is_err());
    }

    #[test]
    fn rejects_missing_or_relative_tools_without_disclosing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let bin = env::current_exe().unwrap();
        let tools = Toolchain {
            cli: bin.clone(),
            capture: bin.clone(),
            sysroot: dir.path().to_owned(),
            lean: bin,
        };
        tools.validate().unwrap();
        for bad in [
            Toolchain {
                cli: "private".into(),
                ..tools.clone()
            },
            Toolchain {
                lean: dir.path().to_owned(),
                ..tools.clone()
            },
            Toolchain {
                capture: dir.path().join("private"),
                ..tools.clone()
            },
            Toolchain {
                sysroot: tools.cli.clone(),
                ..tools.clone()
            },
        ] {
            let err = bad.validate().unwrap_err();
            assert!(!err.message.contains("private") && !err.message.contains('/'));
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn refuses_special_files_and_linked_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{CWD, Mode, mkfifoat};
            mkfifoat(CWD, path.join("pipe"), Mode::RUSR).unwrap();
            assert!(read(path, "pipe", MAX_RECEIPT).is_err());
        }
        fs::write(path.join("one"), b"a").unwrap();
        fs::hard_link(path.join("one"), path.join(RECEIPT)).unwrap();
        assert!(read(path, RECEIPT, MAX_RECEIPT).is_err());
    }
}
