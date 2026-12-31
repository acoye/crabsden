use crabsden::{checks, forward, project, to_rattle, to_rust};
use std::fs;

fn round_trip(source: &str) -> Vec<String> {
    let package = to_rattle(source, "shared", Some("run"), false, None).unwrap();
    assert!(
        package
            .file("BUILD.bazel")
            .unwrap()
            .contains("//library/std")
    );
    let text = package.file("src/lib.rt").unwrap();
    assert!(text.contains("#![dialect(Rust)]"));
    checks::compile(to_rust(text, "shared").unwrap()).unwrap();
    let obligations = &package.report().obligations;
    assert!(
        obligations
            .iter()
            .any(|o| o.contains("poison") && o.contains("abort"))
    );
    obligations.clone()
}

#[test]
fn locks_keep_fallible_results_and_aliases() {
    round_trip(
        r#"
use ::std::sync as primitives;
use primitives::{Mutex as Cell, MutexGuard, LockResult, RwLock, PoisonError, TryLockError};
type Counter = Cell<usize>;
fn acquire(lock: &Counter) -> LockResult<MutexGuard<'_, usize>> { lock.lock() }
fn run(state: &Counter, gate: &RwLock<u32>) -> usize {
    let mut counter = acquire(state).unwrap_or_else(PoisonError::into_inner);
    if state.is_poisoned() { state.clear_poison(); }
    *counter += *gate.read().expect("failed") as usize;
    *gate.write().unwrap() = 0;
    match gate.try_read() {
        Ok(value) => *counter + *value as usize,
        Err(TryLockError::WouldBlock) => 0,
        Err(TryLockError::Poisoned(_)) => 1,
    }
}
"#,
    );
    round_trip(
        r#"
fn run(n: u16) -> u16 {
    use std::sync as s;
    type Boxed = s::Mutex<u16>;
    let mut c: Boxed = Boxed::from(n);
    *c.get_mut().unwrap() += 1;
    *c.try_lock().unwrap() += 1;
    c.into_inner().unwrap()
}
"#,
    );
}

#[test]
fn methods_follow_record_fields_arc_and_declaration_scope() {
    let notes = round_trip(
        r#"
use std::sync::{Arc, Condvar, Mutex as Gate, RwLock};
type Data = Arc<RwLock<usize>>;
struct Shared<T> { state: Gate<Option<T>>, changed: Condvar, data: Data }
impl<T> Shared<T> {
    fn signal(&self) { self.changed.notify_one(); }
}
fn run<Gate>(s: &Arc<Shared<Gate>>) -> Option<Gate> {
    let mut state = s.state.lock().unwrap();
    while state.is_none() {
        state = s.changed.wait(state).unwrap();
    }
    let copy = Arc::clone(&s.data);
    *copy.try_write().unwrap() += 1;
    s.signal();
    state.take()
}
"#,
    );
    assert!(notes.iter().any(|o| o.contains("spurious wakeups")));
    round_trip(
        r#"
use std::sync::{Arc, Barrier};
fn run() -> bool {
    let phase = Arc::new(Barrier::new(1));
    let leader = phase.clone().wait();
    leader.is_leader()
}
"#,
    );
}

#[test]
fn condition_variables_and_once_have_explicit_effects() {
    round_trip(
        r#"
use std::sync::OnceLock;
static READY: OnceLock<u16> = OnceLock::new();
fn run(x: u16) -> u16 { *READY.get_or_init(|| x) }
"#,
    );
    let notes = round_trip(
        r#"
use std::sync::{Condvar, Mutex, Once, OnceLock, WaitTimeoutResult};
use std::time::Duration;
fn expired(t: WaitTimeoutResult) -> bool { t.timed_out() }
fn run(gate: &Mutex<bool>, event: &Condvar, once: &Once, value: &OnceLock<u32>) -> bool {
    once.call_once(|| event.notify_all());
    let guard = gate.lock().unwrap();
    let (_guard, timed) = event.wait_timeout_while(guard, Duration::ZERO, |ready| !*ready).unwrap();
    expired(timed) || *value.get_or_init(|| 2) > 0
}
"#,
    );
    assert!(notes.iter().any(|o| o.contains("unconfined clock")));
    assert!(notes.iter().any(|o| o.contains("initializer reentrancy")));
}

#[test]
fn cross_module_reexports_preserve_method_receivers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        r#"
mod names { pub use ::std::sync::{Arc, Mutex as Gate}; }
mod task {
    use crate::names::{Arc as Owner, Gate};
    struct Holder { counter: Owner<Gate<u32>> }
    pub fn run(h: &Holder) -> u32 { *h.counter.lock().unwrap() }
}
"#,
    )
    .unwrap();
    let package = project::convert(&root, "shared", Some("task::run"), false, None).unwrap();
    checks::compile(to_rust(package.file("src/lib.rt").unwrap(), "shared").unwrap()).unwrap();
}

#[test]
fn no_totality_for_partial_synchronization_or_reannotation() {
    for source in [
        "fn run(g: &std::sync::Barrier) { g.wait(); }",
        "use std::sync::Mutex as M; type Cell = M<bool>; fn run(g: &Cell) { let _guard = g.lock().unwrap(); }",
        "fn run(g: &std::sync::RwLock<usize>) { let _guard = <std::sync::RwLock<_>>::read(g); }",
        "fn run() { use std::sync as x; x::Condvar::new().notify_all(); }",
        "fn run() { std::sync::Once::new().call_once(|| {}); }",
    ] {
        let lower = forward::lower(source, Some("run"), false).unwrap();
        assert_eq!(
            forward::lower(source, Some("run"), true).unwrap_err().code,
            "totality-sync"
        );
        assert_eq!(
            forward::annotate(&lower, None, true).unwrap_err().code,
            "totality-sync"
        );
    }
}

#[test]
fn rejects_unrelated_receivers_wrong_members_and_alias_escapes() {
    for source in [
        "use std::sync::Mutex; fn run(m:&Mutex<u8>, x:u8) { x.lock(); }",
        "fn run(g: &std::sync::Mutex<u8>) { let g = 1; g.lock(); }",
        "fn run(g: &std::sync::Mutex<u8>) { g.replace(1); }",
        "fn run(g: &std::sync::Mutex<u8>) { g.read(); }",
        "fn run(g: &std::sync::RwLock<u8>) { g.lock(); }",
        "fn run(g: &std::sync::Barrier) { g.try_wait(); }",
        "fn run(g: &std::sync::Condvar) { g.wait_timeout_ms(); }",
        "fn run(g: &std::sync::Once) { g.call_once_force(|_| {}); }",
        "fn run() { std::sync::Mutex::<u8>::with_level(1); }",
        "use std::sync::RwLock as G; type Alias = G<u8>; fn run() { Alias::data_ptr(); }",
        "use std::sync as s; fn run() { <s::Barrier>::unknown(); }",
        "use std::sync as s; fn run() { <&s::Barrier>::unknown(); }",
        "type Many<T> = std::sync::Arc<Vec<T>>; fn run(x: Many<std::sync::Mutex<u8>>) { x.lock(); }",
        "use std::sync::Mutex as Alias; fn run<Alias>(x: Alias) { x.lock(); }",
        "use std::sync::Mutex; struct Bag<Mutex>{x:Mutex} fn run(v:Bag<u8>){v.x.lock();}",
        "struct A { state: std::sync::Mutex<u8> } struct B { state: u8 } fn run(a:&A,b:&B){b.state.lock();}",
        "fn run() { core::sync::Mutex::new(1); }",
        "fn run() { std::sync::mpsc::unbounded::<u8>(); }",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
        assert!(!forward::inspect(source).unwrap()[0].eligible, "{source}");
    }
}

#[test]
fn local_wait_and_lock_are_not_standard_effects() {
    let source = "struct Mutex; impl Mutex { fn lock(&self) -> bool { true } } fn run() -> bool { Mutex.lock() }";
    let lower = forward::lower(source, Some("run"), true).unwrap();
    assert!(!lower.needs_std);
    assert!(!lower.obligations.iter().any(|o| o.contains("poison")));
}
