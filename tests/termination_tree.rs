//! Compile both configurations. No projected test or abort is executed.
use crabsden::{crate_target, package::Package};
use std::fs;

fn project(root: &str, child: &str) -> crabsden::Result<Package> {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("lib.rt"), root).unwrap();
    fs::write(src.join("probe.rt"), child).unwrap();
    crate_target::preserve_rattle(tmp.path(), "tree", None)
}

#[test]
fn closed_test_graph_preserves_abort_and_thread_evidence() {
    let root = r#"
#[cfg(test)] mod probe;
#[cfg(test)] use std::thread;
#[cfg(test)] pub fn verify(ok:bool){ if !ok {abort();} }
#[cfg(test)] macro_rules! compare { ($x:expr,$y:expr) => { crate::verify($x==$y) }; }
#[test] fn pair(){
    let (a,b)=thread::join(||5,||9);
    compare!(a+b,14);
}
"#;
    let child = r#"
use super::*;
fn choose(ok:bool){ if !ok { abort() } verify(ok); }
mod nested { use super::*; fn fail()->!{ abort() } }
"#;
    let pkg = project(root, child).unwrap();
    let target = pkg.report().crate_target.as_ref().unwrap();
    assert_eq!(target.files["src/lib.rt"].termination_adaptations, Some(1));
    assert_eq!(target.files["src/lib.rt"].thread_joins, Some(1));
    assert_eq!(
        target.files["src/probe.rt"].termination_adaptations,
        Some(2)
    );
    assert_eq!(
        pkg.file("src/probe.rs")
            .unwrap()
            .matches("::std::process::abort()")
            .count(),
        2
    );
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("out");
    pkg.publish(&path).unwrap();
    let restored = crate_target::restore_rattle(&path, None, false).unwrap();
    assert_eq!(restored.file("src/lib.rt"), Some(root));
    assert_eq!(restored.file("src/probe.rt"), Some(child));
}

#[test]
fn local_aliases_patterns_and_generated_declarations_are_never_rebound() {
    for (root, child) in [
        ("fn r#abort()->u8{1}", "use super::*; fn a()->u8{abort()}"),
        (
            "fn stop()->u8{2} use stop as abort;",
            "use super::*; fn a()->u8{abort()}",
        ),
        (
            "mod m {pub fn abort()->u8{3}} use m::*;",
            "use super::*; fn a()->u8{abort()}",
        ),
        (
            "",
            "use super::*; fn a()->u8{let (abort,_)=(||4,());abort()}",
        ),
        (
            "",
            "use super::*; fn a(f:fn()->u8)->u8{match Some(f){Some(abort)=>abort(),None=>0}}",
        ),
        ("", "use super::*; fn a(abort:fn()->u8)->u8{abort()}"),
        ("", "use super::*; fn a()->u8{fn abort()->u8{6} abort()}"),
        (
            "macro_rules! define{()=>{fn abort()->u8{7}}} define!();",
            "use super::*; fn a()->u8{abort()}",
        ),
    ] {
        let pkg = project(&format!("{root}\nmod probe;"), child).unwrap();
        assert_eq!(pkg.file("src/probe.rs").unwrap().trim(), child);
    }
}

#[test]
fn foreign_globs_opaque_expansions_and_unconditional_joins_remain_unresolved() {
    for root in [
        "use std::io::*; fn f(){abort()}",
        "macro_rules! unknown {()=>{let x=abort();}} fn f(){abort()}",
        "#[cfg(test)] use std::thread; fn f(){thread::join(||1,||2);}",
        "#[cfg(test)] use std::thread; #[cfg(test)] fn f<thread>(){thread::join(||1,||2);}",
        "#[cfg(test)] use std::thread; macro_rules! m{()=>{type thread=u8;}} #[test] fn f(){m!();thread::join(||1,||2);}",
    ] {
        assert!(
            project(&format!("mod probe; {root}"), "").is_err(),
            "{root}"
        );
    }
}
