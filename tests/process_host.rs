//! Run only the locally authored child below. No shell, external command,
//! upstream program or customer build script is used as a fixture.
use crabsden::{checks, crate_target, project, to_rust};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"
use std::process::Command as Launch;
fn build(program: &str) -> Launch {
    let mut child = Launch::new(program);
    child.env_clear().args(["child", "a b"]).env("KEY", "value");
    child
}
pub fn capture(program:&str) -> std::io::Result<(bool, Option<i32>, Vec<u8>, Vec<u8>)> {
    let out = build(program).output()?;
    Ok((out.status.success(), out.status.code(), out.stdout, out.stderr))
}
"#;

fn fixture(dir: &Path, source: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='runner'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
}

#[test]
fn explicit_command_binding_matches_native_execution_and_errors() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    fixture(&input, SOURCE);
    let rt = project::convert(&input, "runner", Some("crate::capture"), false, None).unwrap();
    let evidence = rt
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .process_host
        .as_ref()
        .unwrap();
    assert_eq!(evidence.functions, ["build", "capture"]);
    // The original file-only interface and backend stay byte-for-byte stable.
    assert_eq!(
        evidence.interface_sha256,
        "fa52fa998326275d8d7d9857da42a530a69a1468e79d36743a4903099790313a"
    );
    assert_eq!(
        evidence.rust_backend_sha256,
        "616e3c84f475d7302fb481e61813aac11835b499322114d4e9926676d2a3c656"
    );
    let source = rt.file("src/lib.rt").unwrap();
    assert!(
        !source
            .split_whitespace()
            .collect::<String>()
            .contains("std::process::Command")
    );
    let rust = to_rust(source, "runner").unwrap();
    let out = temp.path().join("out");
    let linked = checks::compile(rust).unwrap();
    assert!(
        linked
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("CrabsdenCommand"))
    );
    linked.publish(&out).unwrap();
    let target = temp.path().join("dialect");
    rt.publish(&target).unwrap();
    let crate_output = crate_target::to_rust(&target, "runner", None).unwrap();
    assert!(
        crate_output
            .file("src/lib.rs")
            .unwrap()
            .contains("impl CrabsdenCommand for ::std::process::Command")
    );
    assert!(
        crate_output
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("CrabsdenCommand"))
    );
    fs::write(
        out.join("src/main.rs"),
        format!("mod original {{ {SOURCE} }}\n")
            + r#"
fn main() {
    if std::env::args().nth(1).as_deref()==Some("child") {
        assert_eq!(std::env::args().nth(2).as_deref(),Some("a b"));
        assert_eq!(std::env::var("KEY").unwrap(),"value");
        assert!(std::env::var_os("CRABSDEN_PARENT_ONLY").is_none());
        print!("hello");
        eprint!("failed");
        std::process::exit(7);
    }
    let exe = std::env::current_exe().unwrap();
    let run = runner::capture::<std::process::Command>;
    let p = exe.to_str().unwrap();
    let result = run(p).unwrap();
    assert_eq!(result,original::capture(p).unwrap());
    assert_eq!(result,(false,Some(7),b"hello".to_vec(),b"failed".to_vec()));
    let missing=exe.join("missing");
    let p=missing.to_str().unwrap();
    assert_eq!(run(p).unwrap_err().kind(),original::capture(p).unwrap_err().kind());
    use runner::CrabsdenCommand as Host;
    let mut cmd = <std::process::Command as Host>::new(exe.as_os_str());
    Host::arg(&mut cmd,"child");
    Host::current_dir(&mut cmd,".");
    Host::env_remove(&mut cmd,"CRABSDEN_PARENT_ONLY");
    assert_eq!(Host::get_program(&cmd),exe.as_os_str());
    assert_eq!(Host::get_current_dir(&cmd),cmd.get_current_dir());
    assert!(Host::get_args(&cmd).eq(cmd.get_args()));
    assert!(Host::get_envs(&cmd).eq(cmd.get_envs()));
    Host::arg(&mut cmd,"a b");
    Host::env(&mut cmd,"KEY","value");
    Host::stdout(&mut cmd, std::fs::File::create("out.txt").unwrap());
    Host::stderr(&mut cmd, std::fs::File::create("err.txt").unwrap());
    let status=Host::status(&mut cmd).unwrap();
    assert_eq!(status.code(),Some(7));
    assert!(!status.success());
    assert_eq!(std::fs::read("out.txt").unwrap(),b"hello");
    assert_eq!(std::fs::read("err.txt").unwrap(),b"failed");
}
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .env("CARGO_TARGET_DIR", temp.path().join("build"))
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CRABSDEN_PARENT_ONLY", "yes")
        .current_dir(&out)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn reject_claims_and_changed_interfaces() {
    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path(), SOURCE);
    let emit = |total| project::convert(tmp.path(), "runner", Some("crate::capture"), total, None);
    assert_eq!(emit(true).err().unwrap().code, "totality-process");
    let rt = emit(false).unwrap();
    let source = rt.file("src/lib.rt").unwrap();
    fs::create_dir(tmp.path().join("proofs")).unwrap();
    fs::write(
        tmp.path().join("proofs/request.json"),
        r#"{"scope":{"roots":["capture"]}}"#,
    )
    .unwrap();
    assert_eq!(emit(false).err().unwrap().code, "totality-process");
    let changed = source.replace("env_clear", "different");
    assert_ne!(source, changed);
    assert_eq!(
        to_rust(&changed, "runner").err().unwrap().code,
        "process-host"
    );
    let different = source.replace("succeeded", "foo");
    assert_eq!(
        to_rust(&different, "runner").err().unwrap().code,
        "process-host"
    );
}

#[test]
fn unsupported_process_shapes_do_not_get_a_host() {
    let tmp = tempfile::tempdir().unwrap();
    for body in [
        "pub fn run() { let CrabsdenHost = Command::new(\"x\"); }",
        "pub fn run() { let _ = Command::new(); }",
        "pub fn run() { let _ = Command::new(\"x\").spawn(); }",
        "pub fn run<T>() { let _ = Command::new(\"x\"); }",
        "pub async fn run() { let _ = Command::new(\"x\"); }",
        "pub fn run() { let _ = Command::new(\"x\").stdin(std::process::Stdio::null()).spawn(); }",
        "struct Wrapper(Command); pub fn run() -> Wrapper { Wrapper(Command::new(\"x\")) }",
    ] {
        fixture(tmp.path(), &format!("use std::process::Command; {body}"));
        assert!(
            project::convert(tmp.path(), "runner", Some("crate::run"), false, None).is_err(),
            "{body}"
        );
    }
}

const STREAMS: &str = r#"
use std::{fs::File,io,path::Path,process::{Command as Program,Stdio as Redirect,Output as Captured}};
struct Launcher { arg: &'static str }
type Fallible<T> = Result<T,io::Error>;
impl Launcher {
    fn load() -> Fallible<Self> { Ok(Self { arg: "child" }) }
    fn launch(&self, program:&Path, file:File) -> io::Result<Captured> {
        let mut cmd=Program::new(program);
        cmd.arg(self.arg);
        self.capture(&mut cmd, file)
    }
    fn capture(&self, cmd:&mut Program, file:File) -> io::Result<Captured> {
        let input:Redirect=Redirect::null();
        cmd.stdin(input).stdout(Redirect::from(file)).stderr(Redirect::piped()).output()
    }
}
fn description(output:&Captured)->String {
    format!("code={}",output.status.code().unwrap_or(-1))
}
pub fn collect(program:&Path,file:File)->io::Result<(String,Captured)> {
    let launcher = Launcher::load()?;
    let result=launcher.launch(program,file)?;
    Ok((format!("observed {}",description(&result)),result))
}
"#;

#[test]
fn inherent_call_chain_owns_streams_and_captures_native_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("input");
    fixture(&input, STREAMS);
    let convert = |total| project::convert(&input, "runner", Some("crate::collect"), total, None);
    assert_eq!(convert(true).unwrap_err().code, "totality-process");
    let rt = convert(false).unwrap();
    let evidence = rt
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .process_host
        .as_ref()
        .unwrap();
    assert_eq!(
        evidence.functions,
        [
            "Launcher::capture",
            "Launcher::launch",
            "collect",
            "description"
        ]
    );
    let source = rt.file("src/lib.rt").unwrap();
    let squashed = source.split_whitespace().collect::<String>();
    assert!(!squashed.contains("::std::process::"));
    assert!(squashed.contains("capture::<CrabsdenHost>"));
    let rust = to_rust(source, "runner").unwrap();
    assert!(
        rust.file("src/lib.rs")
            .unwrap()
            .contains("::std::process::Stdio::from(file)")
    );
    let out = tmp.path().join("out");
    checks::compile(rust).unwrap().publish(&out).unwrap();
    let modified = source.replace("stream_from_file", "fake_file");
    assert_ne!(modified, source);
    assert_eq!(
        to_rust(&modified, "runner").unwrap_err().code,
        "process-host"
    );
    fs::write(
        out.join("src/main.rs"),
        format!("mod original {{ {STREAMS} }}\n")
            + r#"
fn main() {
    use std::{fs,io::{Read,Write}};
    if std::env::args().nth(1).as_deref()==Some("child") {
        assert_eq!(std::io::stdin().read(&mut [0u8]).unwrap(),0);
        std::io::stdout().write_all(&[0,255,42]).unwrap();
        std::io::stderr().write_all(&[128,0,9]).unwrap();
        std::process::exit(13);
    }
    let exe=std::env::current_exe().unwrap();
    let run=runner::collect::<std::process::Command>;
    let (label,out)=run(&exe,fs::File::create("converted").unwrap()).unwrap();
    let (expected,raw)=original::collect(&exe,fs::File::create("original").unwrap()).unwrap();
    assert_eq!(label,expected);
    assert_eq!(label,"observed code=13");
    assert_eq!(out.status.code(),raw.status.code());
    assert_eq!(out.status.success(),raw.status.success());
    assert_eq!(out.stderr,raw.stderr);
    assert_eq!(out.stderr,[128,0,9]);
    assert!(out.stdout.is_empty());
    let diagnostic = format!("{out:?}");
    for field in ["succeeded: false", "exit_code: Some(13)", "stdout: []", "stderr: [128, 0, 9]"] {
        assert!(diagnostic.contains(field), "{diagnostic}");
    }
    assert_eq!(fs::read("converted").unwrap(),fs::read("original").unwrap());
    assert_eq!(fs::read("converted").unwrap(),[0,255,42]);
    let missing=exe.join("missing");
    let err=run(&missing,fs::File::create("missing").unwrap()).unwrap_err();
    assert_eq!(err.kind(),original::collect(&missing,fs::File::create("missing").unwrap()).unwrap_err().kind());
}
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .env("CARGO_TARGET_DIR", tmp.path().join("build"))
        .env("RUSTUP_TOOLCHAIN", "stable")
        .current_dir(out)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn rejects_ambiguous_receivers_or_unverified_stream_sources() {
    let dir = tempfile::tempdir().unwrap();
    for bad in [
        STREAMS.replace("Redirect::from(file)", "Redirect::from(1)"),
        STREAMS.replace("Redirect::from(file)", "Redirect::from()"),
        STREAMS.replace("Redirect::from(file)", "Redirect::from(std::io::stdout())"),
        STREAMS.replace("Redirect::null()", "Redirect::null(1)"),
        STREAMS.replace("Redirect::piped()", "Redirect::piped::<usize>()"),
        STREAMS.replace("let input:Redirect", "let file = 0; let input:Redirect"),
        STREAMS.replace(
            "launcher.launch(program,file)",
            "(&launcher).launch(program,file)",
        ),
        STREAMS.replace(
            "launcher.launch(program,file)",
            "launcher.launch::<u8>(program,file)",
        ),
        STREAMS.replace(
            "let result=launcher",
            "let launcher = launcher; let result=launcher",
        ),
        STREAMS.replace("fn capture(&self", "fn capture<T>(&self"),
        STREAMS.replace(
            "self.capture(&mut cmd, file)",
            "self.capture::<Program>(&mut cmd, file)",
        ),
        STREAMS.replace("let launcher =", "let CrabsdenHost=1; let launcher ="),
        STREAMS.replace(
            "description(&result)",
            "{ let _ = Program::new(); description(&result) }",
        ),
    ] {
        fixture(dir.path(), &bad);
        assert!(
            project::convert(dir.path(), "runner", Some("crate::collect"), false, None).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn distinct_owners_and_direct_file_creation_round_trip_without_launching() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
    use std::{fs::File,io,path::Path,process::{Command,Stdio,ExitStatus}};
    pub struct Runner { pub program: String }
    impl Runner {
        fn finish(&self, out:&Path) -> io::Result<ExitStatus> {
            Command::new(&self.program)
                .stdout(Stdio::from(File::create(out)?))
                .stderr(Stdio::inherit()).status()
        }
    }
    pub struct Tag { pub value: i32 }
    impl Tag { fn finish(&self, _: &Path) -> i32 { self.value } }
    pub fn execute(run:&Runner,tag:&Tag,out:&Path) -> io::Result<bool> {
        let expected=tag.finish(out);
        Ok(run.finish(out)?.code() == Some(expected))
    }
    "#;
    fixture(dir.path(), source);
    let rt = project::convert(dir.path(), "runner", Some("crate::execute"), false, None).unwrap();
    let evidence = rt
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .process_host
        .as_ref()
        .unwrap();
    assert_eq!(evidence.functions, ["Runner::finish", "execute"]);
    let source = rt.file("src/lib.rt").unwrap();
    let compact = source.split_whitespace().collect::<String>();
    assert!(compact.contains("run.finish::<CrabsdenHost>"));
    assert!(compact.contains("tag.finish(out)"));
    checks::compile(to_rust(source, "runner").unwrap()).unwrap();
}

#[test]
fn unit_receiver_and_associated_calls_require_the_same_host() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
    use std::{process::Command,io};
    struct Task;
    impl Task {
        fn command(program:&str)->Command { Command::new(program) }
        fn check(&self,program:&str)->io::Result<bool> {
            Ok(Self::command(program).status()?.success())
        }
    }
    pub fn run(program:&str)->io::Result<bool> {
        let task=Task;
        task.check(program)
    }
    "#;
    fixture(dir.path(), source);
    let convert = || project::convert(dir.path(), "runner", Some("crate::run"), false, None);
    let rt = convert().unwrap();
    assert_eq!(
        rt.report()
            .resolution
            .as_ref()
            .unwrap()
            .process_host
            .as_ref()
            .unwrap()
            .functions,
        ["Task::check", "Task::command", "run"]
    );
    checks::compile(to_rust(rt.file("src/lib.rt").unwrap(), "runner").unwrap()).unwrap();
    fixture(
        dir.path(),
        &source.replace(
            "let task=Task;",
            "fn nested()->Command{Command::new(\"x\")} let task=Task;",
        ),
    );
    assert!(convert().is_err());
}

#[test]
fn existing_stream_interface_recovers_output_and_status_error_paths() {
    let dir = tempfile::tempdir().unwrap();
    fixture(
        dir.path(),
        r#"
        use std::process::{Command, Stdio};
        pub fn failures(program: &str) -> bool {
            let mut child = Command::new(program);
            child.stdin(Stdio::null());
            let first = child.output().unwrap_err();
            let second = child.status().expect_err("missing program");
            first.kind() == second.kind()
        }
    "#,
    );
    let rt = project::convert(dir.path(), "runner", Some("crate::failures"), false, None).unwrap();
    let host = rt
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .process_host
        .as_ref()
        .unwrap();
    // Both output records must support formatting before Rust recovery.
    assert_ne!(
        host.interface_sha256,
        "815a6ca5efdb30745107c151a4a417da05eca20968fba6457e2b080ed611803e"
    );
    let source = rt.file("src/lib.rt").unwrap();
    assert_eq!(
        source
            .split_whitespace()
            .collect::<String>()
            .matches("derive(Debug)")
            .count(),
        2
    );
    let rust = to_rust(source, "runner").unwrap();
    let linked = rust.file("src/lib.rs").unwrap();
    let backend = &linked[linked
        .find("// Rust callers choose std::process::Command")
        .unwrap()..];
    use sha2::Digest;
    assert_eq!(
        host.rust_backend_sha256,
        format!("{:x}", sha2::Sha256::digest(backend))
    );
    assert!(
        rust.report()
            .obligations
            .iter()
            .any(|o| o.contains("panic text can differ"))
    );
    checks::compile(rust).unwrap();
    for changed in [
        source.replace("succeeded", "other_field"),
        source.replace("stderr", "other_stream"),
        format!("{source}\nimpl CrabsdenOutput {{ fn changed() {{}} }}\n"),
        format!("{source}\nimpl crate::CrabsdenExit {{ fn changed() {{}} }}\n"),
    ] {
        assert_ne!(changed, source);
        assert_eq!(
            to_rust(&changed, "runner").unwrap_err().code,
            "process-host"
        );
    }
}

#[test]
fn formatted_result_does_not_require_a_stream_constructor() {
    let dir = tempfile::tempdir().unwrap();
    fixture(
        dir.path(),
        r#"
        use std::process::Output as Record;
        pub fn describe(record: Record) {
            assert!(record.status.success(), "bad child {record:?}");
        }
    "#,
    );
    let rt = project::convert(dir.path(), "runner", Some("crate::describe"), false, None).unwrap();
    let source = rt.file("src/lib.rt").unwrap();
    assert!(!source.contains("stream_piped"));
    checks::compile(to_rust(source, "runner").unwrap()).unwrap();
}
