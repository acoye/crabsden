//! Exercise only an original, local child built by this test. Never pass a
//! command string to a shell or invoke programs from a migration input.
use crabsden::{checks, project, to_rust};
use std::{fs, path::Path, process::Command};

fn fixture(root: &Path, source: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='workers'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
}

#[test]
fn binary_binds_exact_command_entry_while_library_keeps_host() {
    for (output, result) in [
        ("", ""),
        (" -> ()", "()"),
        (
            " -> ::std::process::ExitCode",
            "::std::process::ExitCode::SUCCESS",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("input");
        fixture(
            &input,
            &format!(
                r#"
fn invoke() {{ let _ = std::process::Command::new("not-executed").status(); }}
fn main(){output} {{ invoke(); {result} }}
"#
            ),
        );
        let rt = project::convert(&input, "workers", Some("crate::main"), false, None).unwrap();
        let source = rt.file("src/lib.rt").unwrap();
        let binary = to_rust(source, "workers").unwrap();
        let rust = binary.file("src/main.rs").unwrap();
        assert!(rust.contains("__rr_entry::<::std::process::Command>()"));
        assert!(
            binary
                .report()
                .obligations
                .iter()
                .any(|o| o.contains("Running this binary"))
        );
        checks::compile(binary).unwrap();
        let path = temp.path().join("project");
        rt.publish(&path).unwrap();
        let library = crabsden::crate_target::to_rust(&path, "workers", None).unwrap();
        let rust = library.file("src/lib.rs").unwrap();
        let syntax = syn::parse_file(rust).unwrap();
        assert!(
            syntax
                .items
                .iter()
                .any(|item| matches!(item, syn::Item::Fn(f)
            if f.sig.ident == "main" && f.sig.generics.params.len() == 1))
        );
        assert!(!rust.contains("__rr_entry"));
        checks::compile(library).unwrap();
        for extra in ["fn __rr_entry() {}", "fn alias() { main(); }"] {
            assert_eq!(
                to_rust(&format!("{source}\n{extra}\n"), "workers")
                    .unwrap_err()
                    .code,
                "entry-point"
            );
        }
        let at = source.find("fn main").unwrap();
        let mut changed = source.to_owned();
        changed.insert_str(at + source[at..].find('<').unwrap() + 1, "Other, ");
        assert_eq!(
            to_rust(&changed, "workers").unwrap_err().code,
            "entry-point"
        );
    }
}

#[test]
fn lone_entry_rejects_modified_generics_shadowed_constructors_and_aliased_impls() {
    let temp = tempfile::tempdir().unwrap();
    fixture(
        temp.path(),
        r#"
fn main() {
    let status = std::process::Command::new("not-executed").status().unwrap();
    assert!(status.success());
}
"#,
    );
    let rt = project::convert(temp.path(), "workers", Some("crate::main"), false, None).unwrap();
    let source = rt.file("src/lib.rt").unwrap();
    checks::compile(to_rust(source, "workers").unwrap()).unwrap();
    let at = source.find("fn main").unwrap();
    let mut changed = source.to_owned();
    changed.insert_str(at + source[at..].find('<').unwrap() + 1, "Other, ");
    assert_eq!(
        to_rust(&changed, "workers").unwrap_err().code,
        "entry-point"
    );
    for changed in [
        source
            .replace(
                "impl CrabsdenExit",
                "type Alternate = CrabsdenExit; impl Alternate",
            )
            .replace("self.succeeded", "false"),
        format!("{source}\nfn Ok<T>(_: T) -> ::std::io::Result<T> {{ panic!(\"shadowed\") }}\n"),
        format!(
            "{source}\nmod shadow {{ type Alternate = crate::CrabsdenExit; impl Alternate {{ fn changed() {{}} }} }}\n"
        ),
    ] {
        assert_ne!(changed, source);
        assert_eq!(
            to_rust(&changed, "workers").unwrap_err().code,
            "process-host"
        );
    }
}

const WORK: &str = r#"
use std::process::{Command as Start, Stdio};
pub fn run(program: &str, cancel: bool) -> std::io::Result<(bool, Vec<u8>, Vec<u8>)> {
    let mut child = Start::new(program)
        .arg(if cancel { "cancel" } else { "reply" })
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if child.id() == 0 { panic!("missing pid"); }
    let _observed = child.try_wait()?;
    if cancel {
        child.kill()?;
        let status = child.wait()?;
        return Ok((status.success(), Vec::new(), Vec::new()));
    }
    let result = child.wait_with_output()?;
    Ok((result.status.success(), result.stdout, result.stderr))
}
"#;

#[test]
fn explicit_host_preserves_child_lifetime_and_output() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    fixture(&input, WORK);
    let rt = project::convert(&input, "workers", Some("crate::run"), false, None).unwrap();
    let source = rt.file("src/lib.rt").unwrap();
    assert!(source.contains("CrabsdenChild"));
    assert!(rt.report().obligations.iter().any(|o| o.contains("reap")));
    let out = temp.path().join("rust");
    let rust = to_rust(source, "workers").unwrap();
    assert!(
        rust.file("src/lib.rs")
            .unwrap()
            .contains("impl CrabsdenChild for ::std::process::Child")
    );
    checks::compile(rust).unwrap().publish(&out).unwrap();
    fs::write(out.join("src/main.rs"),format!("mod original {{ {WORK} }}\n")+r#"
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("cancel") => { std::thread::sleep(std::time::Duration::from_secs(3)); return; }
        Some("reply") => { print!("one"); eprint!("two"); return; }
        _ => {}
    }
    let exe = std::env::current_exe().unwrap();
    let program = exe.to_str().unwrap();
    let translated = workers::run::<std::process::Command>;
    let reply = translated(program, false).unwrap();
    assert_eq!(reply,original::run(program, false).unwrap());
    assert_eq!(reply,(true,b"one".to_vec(),b"two".to_vec()));
    let stopped = translated(program, true).unwrap();
    assert_eq!(stopped,original::run(program, true).unwrap());
    assert!(!stopped.0);
    let missing = exe.join("missing");
    let name = missing.to_str().unwrap();
    assert_eq!(translated(name,false).unwrap_err().kind(),original::run(name,false).unwrap_err().kind());
}
"#).unwrap();
    let result = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", temp.path().join("build"))
        .current_dir(&out)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for (from, to) in [
        ("fn kill(", "fn stop("),
        ("fn spawn", "fn other"),
        ("fn id(", "fn ident("),
    ] {
        let changed = source.replacen(from, to, 1);
        assert_ne!(source, changed);
        assert!(to_rust(&changed, "workers").is_err());
    }
    assert!(project::convert(&input, "workers", Some("crate::run"), true, None).is_err());
}

#[test]
fn explicit_error_paths_and_direct_owned_successes() {
    for init in [
        "match Command::new(p).spawn() { Ok(c) => c, Err(_) => return false }",
        "Command::new(p).spawn().unwrap()",
        "Command::new(p).spawn().expect(\"start\")",
    ] {
        let temp = tempfile::tempdir().unwrap();
        fixture(temp.path(),&format!("use std::process::Command;
            pub fn run(p: &str) -> bool {{
                let mut child = {init};
                match child.try_wait() {{
                    Ok(Some(_)) => child.wait_with_output().map(|o| o.status.success()).unwrap_or(false),
                    _ => {{let _=child.kill();let _=child.wait();false}}
                }}
            }}"));
        let rt = project::convert(temp.path(), "workers", Some("crate::run"), false, None).unwrap();
        checks::compile(to_rust(rt.file("src/lib.rt").unwrap(), "workers").unwrap()).unwrap();
    }
}

#[test]
fn unknown_receivers_escapes_shadowing_and_unmanaged_children_are_rejected() {
    for body in [
        "let _=Command::new(p).spawn();",
        "let c=Command::new(p).spawn().unwrap(); drop(c);",
        "let mut c=Command::new(p).spawn().unwrap(); c.kill().unwrap();",
        "let mut c=Command::new(p).spawn().unwrap(); let _=c.stdin.take(); c.wait().unwrap();",
        "let mut c=Command::new(p).spawn().unwrap(); let _=c.wait(1);",
        "let mut c=Command::new(p).spawn().unwrap(); let _=c.wait(); let c=2;",
        "let mut c=Command::new(p).spawn().unwrap(); let _=&c; let _=c.wait();",
        "let mut c=Command::new(p).spawn().unwrap(); let _=c.wait(); let _=Command::new(p).spawn();",
        "let mut c=Command::new(p).spawn().unwrap(); let _=c.wait(); let _=Command::new(p).r#spawn();",
        "let mut c=Command::new(p).spawn().unwrap(); let _=format!(\"{c:?}\"); let _=c.wait();",
        "let mut c=Command::new(p).spawn().unwrap(); let _=format!(\"{}\", format!(\"{c:?}\")); let _=c.wait();",
        "let mut c=Command::new(p).spawn().unwrap(); let _later=move || c.wait_with_output();",
        "let mut c=Command::new(p).spawn().unwrap(); let _later=async move { c.wait() };",
        "let mut c=Command::new(p).spawn().unwrap(); let _=c.wait(); let CrabsdenChild=1;",
        "let mut c=Command::new(p).spawn().unwrap(); let _=c.wait(); let _=other.spawn();",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        fixture(
            tmp.path(),
            &format!("use std::process::Command; pub fn run(p:&str) {{ {body} }}"),
        );
        assert!(
            project::convert(tmp.path(), "workers", Some("crate::run"), false, None).is_err(),
            "{body}"
        );
    }
}
