use crabsden::{Result, crate_target, package::Package};
use std::{collections::BTreeMap, fs, process::Command};

const PROVIDER: &str = r#"#![dialect(Rust)]
use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
static ENDS: AtomicU8 = AtomicU8::new(0);
pub struct End;
impl Drop for End {
    fn drop(&mut self) { ENDS.fetch_add(1, SeqCst); }
}
pub fn ends() -> u8 { ENDS.load(SeqCst) }
pub trait Sample {
    type Slice<'z> where Self: 'z;
    fn read<'z>(&'z mut self) -> Option<Self::Slice<'z>>;
}
"#;

const CLIENT: &str = r#"
use sensor::{End, Sample, ends};
struct Reading<'b>(&'b u8);

#[derive(Drop)]
struct Rising(u8, End);
impl Sample for Rising {
    type Slice<'t> = Reading<'t>;
    fn read<'t>(&'t mut self) -> Option<Reading<'t>> {
        self.0 += 1;
        Some(Reading(&self.0))
    }
}
impl Rising {
    fn read(&mut self) -> Option<Reading<'_>> { None }
}

#[derive(Drop)]
struct Falling(u8, End);
impl Sample for Falling {
    type Slice<'t> = Reading<'t>;
    fn read<'t>(&'t mut self) -> Option<Reading<'t>> {
        self.0 -= 1;
        Some(Reading(&self.0))
    }
}

fn pair(mut probe: Box<dyn for<'r> Sample<Slice<'r> = Reading<'r>> + Drop>) -> u8 {
    let a = *probe.read().unwrap().0;
    let b = *probe.read().unwrap().0;
    10 * a + b
}

fn main() -> u8
    ensures { result ≡ 0 }
{
    let up = pair(Box::new(Rising(2, End)));
    let down = pair(Box::new(Falling(8, End)));
    if up == 34 && down == 76 && ends() == 2 { 0 } else { 1 }
}
"#;

fn translate(input: &str) -> Result<Package> {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let dep = dir.join("sensor");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::write(dep.join("src/lib.rt"), PROVIDER).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(dir.join("src/main.rt"), input).unwrap();
    crate_target::with_dependencies(
        dir,
        "meter",
        None,
        &BTreeMap::from([("sensor".into(), dep)]),
    )
}

#[test]
fn boxed_calls_preserve_mutation_dispatch_borrow_and_destruction() {
    let pkg = translate(CLIENT).unwrap();
    let rust = pkg.file("src/main.rs").unwrap();
    assert!(rust.contains("Box<dyn __rr_dyn_lending::Bridge"));
    assert!(rust.contains("for<'a> super::Sample<Slice<'a> = super::Reading<'a>>"));
    assert!(rust.contains("<Self as super::Sample>::read(self)"));
    assert_eq!(rust.matches("probe.read()").count(), 2);
    assert!(!rust.contains("unsafe"));
    let file = &pkg.report().crate_target.as_ref().unwrap().files["src/main.rt"];
    assert_eq!(file.dyn_trait_adaptations, Some(1));
    for edit in &file.erasures {
        assert!(CLIENT.get(edit.start..edit.end).is_some());
    }
    assert!(
        file.erasures
            .iter()
            .any(|e| CLIENT[e.start..e.end].contains("result ≡ 0"))
    );
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("app");
    pkg.publish(&out).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(out)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--locked", "--offline", "--quiet"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn rustc_still_checks_the_family_equality_and_exclusive_borrow() {
    let wrong = CLIENT
        .replace(
            "struct Reading<'b>",
            "struct Other<'b>(&'b u8); struct Reading<'b>",
        )
        .replace("= Reading<'r>", "= Other<'r>");
    let err = translate(&wrong).unwrap_err();
    assert_eq!(err.code, "rustc");
    assert!(err.message.contains("E0271"), "{err:?}");
    let overlap = CLIENT
        .replace(
            "let a = *probe.read().unwrap().0;",
            "let a = probe.read().unwrap();",
        )
        .replace("10 * a + b", "10 * *a.0 + b");
    let err = translate(&overlap).unwrap_err();
    assert_eq!(err.code, "rustc");
    assert!(err.message.contains("E0499"), "{err:?}");
}

#[test]
fn unsupported_shapes_do_not_acquire_a_bridge() {
    let plain = CLIENT
        .replace(" + Drop", "")
        .replace("#[derive(Drop)]", "")
        .replace("    ensures { result ≡ 0 }", "");
    for source in [
        format!("#![dialect(Rust)]\n{plain}"),
        format!("use std::boxed::Box;\n{CLIENT}"),
        CLIENT.replace("fn pair(", "pub fn pair("),
        CLIENT.replace(" + Drop", " + Send + Drop"),
        CLIENT.replace("= Reading<'r>", "= Reading<'static>"),
        CLIENT.replace("let b =", "let _expose = &probe; let b ="),
        CLIENT.replace("let b =", "let mut probe = probe; let b ="),
        CLIENT.replace("let b =", "let _ = stringify!(probe); let b ="),
        CLIENT.replace("let b =", "let _ = probe.other(); let b ="),
    ] {
        let err = translate(&source).unwrap_err();
        assert_eq!(err.code, "rustc", "{err:?}");
        assert!(err.message.contains("E0038"), "{err:?}");
    }
    let collision = format!("{CLIENT}\nfn __rr_dyn_bogus() {{}}");
    assert_eq!(translate(&collision).unwrap_err().code, "dyn-trait");
}
