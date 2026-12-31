use crabsden::crate_target;
use std::{fs, process::Command};

#[test]
fn keyed_state_and_listener_preserve_mutation_and_early_notices() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.rt");
    fs::write(
        &input,
        r#"
use ::std::marker::{Brand, Model, PhantomData};
use std::cell::HasKey;
use std::algebra::Half as Ticket;
use std::sync::{Arc, KeyedMutex as Gate, Condvar, Listener, mpsc};

trait Class { ghost tag: { ℕ }; }
impl Class for Brand { ghost tag = { 17 }; }
#[keyed_by(Class)]
struct State<C: Class> {
    count: u32,
    token: Ticket,
    kind: PhantomData<C>,
}
impl<C: Class> Model for State<C> { ghost Value = { ℕ }; }
impl<C: Class> HasKey for State<C> {
    ghost Key = { ℕ };
    ghost key = { λ _. 17 };
}

fn require(value: bool) { if !value { std::process::exit(1); } }

fn main() {
    require(std::mem::size_of::<Brand>() == 0);
    require(std::mem::size_of::<Ticket>() == 0);
    let (token, mut mine) = Ticket::pair();
    let state = Arc::new(Gate::new(State::<Brand>{ count: 7, token, kind: PhantomData }));
    let event = Arc::new(Condvar::new());
    let child = state.clone();
    let signal = event.clone();
    let (ready, done) = mpsc::channel();

    std::thread::spawn_detached(move || {
        let early: Listener<'_> = signal.listen();
        signal.notify_one();
        early.wait();
        child.with(|record| {
            mine.advance(&mut record.token);
            record.count += 2;
        });
        ready.send(()).unwrap();
        loop {
            let change = signal.listen();
            if child.with(|record| record.count) == 12 { break; }
            change.wait();
        }
        ready.send(()).unwrap();
    });
    let bound = std::time::Duration::from_secs(3);
    done.recv_timeout(bound).unwrap();
    require(state.with(|record| {
        let before = record.count;
        record.count += 3;
        before
    }) == 9);
    event.notify_all();
    done.recv_timeout(bound).unwrap();
}
"#,
    )
    .unwrap();
    let pkg = crate_target::to_rust(&input, "watcher", None).unwrap();
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("HasKey"))
    );
    let out = dir.path().join("out");
    pkg.publish(&out).unwrap();
    let returned = crate_target::to_rattle_workspace(&out, &out, None, false, false).unwrap();
    assert!(
        returned
            .report()
            .crate_target
            .as_ref()
            .unwrap()
            .round_trip_compiler
            .is_some()
    );
    let bin = dir.path().join("watcher");
    let build = Command::new("rustc")
        .args(["--edition=2024", "--forbid=unsafe_code"])
        .arg(out.join("src/main.rs"))
        .arg("-o")
        .arg(&bin)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let result = Command::new(bin).output().unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn keyed_adapter_preserves_custom_types_and_rejects_bad_witnesses() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    for source in [
        "mod std { pub mod marker { pub struct Brand; } } use std::marker::Brand;",
        "#![dialect(Rust)] use std::sync::Condvar; pub fn create()->Condvar { Condvar::new() }",
        "use std::marker::PhantomData; struct Brand;",
    ] {
        fs::write(&input, source).unwrap();
        let pkg = crate_target::to_rust(&input, "ordinary", None).unwrap();
        assert!(!pkg.file("src/lib.rs").unwrap().contains("__rr_sync"));
    }
    for (source, code) in [
        ("use std::cell::HasKey; use other::*;", "sync-runtime"),
        ("use std::marker::{self, Brand};", "sync-runtime"),
        (
            "use std::algebra::Half; fn f(){ let a=Half::pair().0; let _b=a; let _c=a; }",
            "rustc",
        ),
        (
            "fn f(){ let _ = std::sync::KeyedMutex::new(42u8); }",
            "rustc",
        ),
        (
            "trait Select {} pub impl Select for u8 as Other {}",
            "unsupported-syntax",
        ),
    ] {
        fs::write(&input, source).unwrap();
        assert_eq!(
            crate_target::to_rust(&input, "wrong", None)
                .unwrap_err()
                .code,
            code,
            "{source}"
        );
    }
}
