//! Re-elaborate validated, in-memory sources with an explicitly trusted
//! compiler. Private staging isolates outputs, but is not a Lean sandbox.
mod kernel;
use super::runner;
use crate::{Diagnostic, Result, package::digest};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const MODULES: [&str; 5] = ["Captured", "Spec", "Expected", "Proof", "Check"];
const MAX_FILE: usize = 64 * 1024 * 1024;
const BUDGET: Duration = Duration::from_secs(120);

/// Absolute paths supplied by the caller. The compiler and both library
/// roots must be trusted, including any code executed during elaboration.
#[derive(Clone)]
pub struct LeanToolchain {
    pub lean: PathBuf,
    pub trusted: PathBuf,
    pub mir_wp: PathBuf,
}

fn error(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("lean-recheck", message)
}

impl LeanToolchain {
    fn validate(&self) -> Result<()> {
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err(error("Lean rechecking requires Linux or macOS"));
        }
        if !runner::executable(&self.lean) {
            return Err(error(
                "expected an absolute path to the trusted Lean executable",
            ));
        }
        for path in [&self.mir_wp, &self.trusted] {
            if !path.is_absolute() || !path.is_dir() {
                return Err(error(
                    "expected absolute paths to trusted Lean library directories",
                ));
            }
        }
        Ok(())
    }

    fn search_path(&self, dir: &Path) -> Result<std::ffi::OsString> {
        env::join_paths([dir, &self.mir_wp, &self.trusted])
            .map_err(|_| error("invalid directory in Lean search path"))
    }

    fn command(&self, dir: &Path, module: &str, replay: bool) -> Result<Command> {
        let mut command = Command::new(&self.lean);
        if replay {
            kernel::configure(&mut command, module);
        }
        command
            .current_dir(dir)
            .env_clear()
            .env("LEAN_PATH", self.search_path(dir)?)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args(["-DwarningAsError=true", "-o"])
            .arg(format!("{module}.olean"))
            .arg(format!("{module}.lean"));
        Ok(command)
    }
}

// At each boundary compare every source and every completed dependency.
// A new file can only be an output of the stage that just finished. In
// particular, reject premature .oleans and unexpected modules on LEAN_PATH.
fn inspect(
    dir: &Path,
    known: &mut BTreeMap<String, String>,
    completed: Option<&str>,
) -> Result<()> {
    let invalid = || error("unexpected, missing or invalid file in private Lean staging");
    let mut count = 0;
    for entry in fs::read_dir(dir).map_err(|_| invalid())? {
        let entry = entry.map_err(|_| invalid())?;
        let filename = entry.file_name().into_string().map_err(|_| invalid())?;
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            return Err(invalid());
        }
        let previous = known.get(&filename);
        if previous.is_none()
            && !matches!(
                completed.and_then(|m| filename.strip_prefix(m)),
                Some(".olean" | ".olean.private" | ".olean.server" | ".ir" | ".ir.sig")
            )
        {
            return Err(invalid());
        }
        let hash = digest(runner::read(dir, &filename, MAX_FILE).map_err(|_| invalid())?);
        if let Some(expected) = previous {
            if expected != &hash {
                return Err(error("staged Lean input or dependency changed"));
            }
        } else {
            known.insert(filename, hash);
        }
        count += 1;
    }
    if count != known.len() || completed.is_some_and(|m| !known.contains_key(&format!("{m}.olean")))
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn run(
    tools: &LeanToolchain,
    captured: &[u8],
    spec: &[u8],
    expected: &[u8],
    proof: &[u8],
    check: &[u8],
) -> Result<()> {
    staged(
        tools,
        [captured, spec, expected, proof, check],
        BUDGET,
        None,
    )
}

pub(super) fn replay(
    tools: &LeanToolchain,
    sources: [&[u8]; 5],
    expected_sha256: &str,
) -> Result<()> {
    staged(tools, sources, BUDGET, Some(expected_sha256))
}

fn staged(
    tools: &LeanToolchain,
    sources: [&[u8]; 5],
    budget: Duration,
    replay_pin: Option<&str>,
) -> Result<()> {
    tools.validate()?;
    let replay = replay_pin
        .map(|pin| kernel::Replay::new(tools, pin))
        .transpose()?;
    let failed = |_| error("could not stage private Lean inputs");
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let temp = builder.prefix("lean-recheck-").tempdir().map_err(failed)?;
    let dir = temp.path().canonicalize().map_err(failed)?;
    let mut known = BTreeMap::new();
    for (module, bytes) in MODULES.into_iter().zip(sources) {
        if bytes.is_empty() || bytes.len() > MAX_FILE {
            return Err(error(format!("invalid input for {module}.lean")));
        }
        let filename = format!("{module}.lean");
        fs::File::create_new(dir.join(&filename))
            .map_err(failed)?
            .write_all(bytes)
            .map_err(failed)?;
        known.insert(filename, digest(bytes));
    }
    inspect(&dir, &mut known, None)?;
    for module in MODULES {
        let stage =
            |why: Diagnostic| error(format!("{module}.lean recheck failed ({})", why.message));
        let command = tools.command(&dir, module, replay.is_some())?;
        runner::invoke(command, budget, "Lean").map_err(stage)?;
        inspect(&dir, &mut known, Some(module)).map_err(stage)?;
    }
    if let Some(replay) = replay {
        replay.run(&dir, &mut known, budget)?;
    }
    temp.close()
        .map_err(|_| error("could not remove private Lean staging directory"))
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn rejects_relative_invalid_and_ambiguous_search_paths() {
        let dir = tempfile::tempdir().unwrap();
        let tools = LeanToolchain {
            lean: env::current_exe().unwrap(),
            mir_wp: dir.path().to_owned(),
            trusted: dir.path().to_owned(),
        };
        let plain = dir.path().join("not-executable");
        fs::write(&plain, b"data").unwrap();
        tools.validate().unwrap();
        for bad in [
            LeanToolchain {
                lean: "lean".into(),
                ..tools.clone()
            },
            LeanToolchain {
                lean: plain,
                ..tools.clone()
            },
            LeanToolchain {
                lean: tools.mir_wp.clone(),
                ..tools.clone()
            },
            LeanToolchain {
                trusted: tools.lean.clone(),
                ..tools.clone()
            },
            LeanToolchain {
                mir_wp: ".".into(),
                ..tools.clone()
            },
        ] {
            assert!(bad.validate().is_err());
        }
        let ambiguous = LeanToolchain {
            trusted: dir.path().join("two:roots"),
            ..tools
        };
        fs::create_dir(&ambiguous.trusted).unwrap();
        assert!(ambiguous.command(dir.path(), "Check", false).is_err());
    }

    // Emulates only the compiler protocol. The helper is independent of
    // all archived material and its outputs have no verification meaning.
    const STUB: &str = r#"
use std::{env,fs,os::unix::fs::{symlink,PermissionsExt},path::Path};
fn main() {
    let dir=env::current_dir().unwrap();
    let roots:Vec<_>=env::split_paths(&env::var_os("LEAN_PATH").unwrap()).collect();
    assert_eq!(roots.len(),3);
    assert_eq!(roots[0],dir);
    assert!(roots[1].ends_with("mir $ root"));
    let mode=roots[2].file_name().unwrap().to_str().unwrap();
    for var in ["HOME","PATH","LEAN_SYSROOT","LEAN_SRC_PATH","LD_PRELOAD"] {
        assert!(env::var_os(var).is_none());
    }
    assert_eq!(fs::metadata(".").unwrap().permissions().mode()&0o777,0o700);
    let args:Vec<_>=env::args().skip(1).collect();
    assert_eq!(&args[..2],["-DwarningAsError=true","-o"]);
    assert_eq!(args.len(),4);
    let names=["Captured","Spec","Expected","Proof","Check"];
    let i=names.iter().position(|name| args[3]==format!("{name}.lean")).unwrap();
    let module=names[i];
    let obj=&args[2];
    assert_eq!(obj,&format!("{module}.olean"));
    for (j,name) in names.into_iter().enumerate() {
        assert_eq!(fs::read_to_string(format!("{name}.lean")).unwrap(),name);
        assert_eq!(Path::new(&format!("{name}.olean")).exists(),j<i);
    }
    let marker=roots[2].join("last");
    fs::write(marker,dir.as_os_str().as_encoded_bytes()).unwrap();
    if mode=="slow" {std::thread::sleep(std::time::Duration::from_secs(3));}
    if mode=="missing" {return}
    if mode=="directory" {return fs::create_dir(obj).unwrap()}
    if mode=="symlink" {return symlink(&args[3],obj).unwrap()}
    if mode=="hardlink" {return fs::hard_link(&args[3],obj).unwrap()}
    if mode=="empty" {return fs::write(obj,[]).unwrap()}
    if mode=="oversized" {return fs::File::create(obj).unwrap().set_len(64*1024*1024+1).unwrap()}
    fs::write(obj,module).unwrap();
    if i<4 {
        for suffix in [".olean.server",".olean.private",".ir",".ir.sig"] {
            fs::write(format!("{module}{suffix}"),module).unwrap();
        }
    }
    if module==mode {
        eprintln!("private output {}",dir.display());
        std::process::exit(1)
    }
    match (mode,i) {
        ("shadow",0)=>fs::write("Proof.olean",b"premature").unwrap(),
        ("surplus",0)=>fs::write("Other.olean",b"unexpected").unwrap(),
        ("source",1)=>fs::write("Proof.lean",b"other").unwrap(),
        ("removed",2)=>fs::remove_file("Spec.lean").unwrap(),
        ("dependency",3)=>fs::write("Expected.olean",b"modified").unwrap(),
        ("auxiliary",4)=>fs::write("Proof.ir",b"other").unwrap(),
        _=>()
    }
}
"#;

    #[test]
    fn only_a_fresh_complete_sequence_succeeds_and_staging_is_removed() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let source = dir.join("helper.rs");
        let lean = dir.join("test $ lean");
        fs::write(&source, STUB).unwrap();
        assert!(
            Command::new("rustc")
                .env("RUSTUP_TOOLCHAIN", "stable")
                .args(["--edition=2024", "--forbid=unsafe_code"])
                .arg(source)
                .arg("-o")
                .arg(&lean)
                .status()
                .unwrap()
                .success()
        );
        let mir_wp = dir.join("mir $ root");
        fs::create_dir(&mir_wp).unwrap();
        fs::write(mir_wp.join("Captured.olean"), b"unrelated").unwrap();
        let tools = |mode: &str| {
            let trusted = dir.join(mode);
            fs::create_dir(&trusted).unwrap();
            LeanToolchain {
                lean: lean.clone(),
                trusted,
                mir_wp: mir_wp.clone(),
            }
        };
        let run_case = |mode: &str| {
            let tools = tools(mode);
            let result = run(
                &tools,
                b"Captured",
                b"Spec",
                b"Expected",
                b"Proof",
                b"Check",
            );
            let path = PathBuf::from(OsString::from_vec(
                fs::read(tools.trusted.join("last")).unwrap(),
            ));
            assert!(!path.exists());
            result
        };
        run_case("ok").unwrap();
        for (mode, stage) in [
            ("missing", "Captured"),
            ("empty", "Captured"),
            ("directory", "Captured"),
            ("symlink", "Captured"),
            ("hardlink", "Captured"),
            ("oversized", "Captured"),
            ("shadow", "Captured"),
            ("surplus", "Captured"),
            ("source", "Spec"),
            ("removed", "Expected"),
            ("dependency", "Proof"),
            ("auxiliary", "Check"),
        ]
        .into_iter()
        .chain(MODULES.map(|name| (name, name)))
        {
            let err = run_case(mode).unwrap_err();
            assert_eq!(err.code, "lean-recheck");
            assert!(
                err.message.contains(&format!("{stage}.lean")),
                "{mode}: {err}"
            );
            assert!(!err.message.contains("private output") && !err.message.contains('/'));
        }
        let err = staged(
            &tools("slow"),
            MODULES.map(str::as_bytes),
            Duration::from_millis(100),
            None,
        )
        .unwrap_err();
        assert!(err.message.contains("timed out") && err.message.contains("Captured.lean"));
    }
}
