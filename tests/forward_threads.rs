use crabsden::{checks, forward, to_rattle, to_rust};

#[test]
fn scoped_threads_require_resolved_lexical_receivers() {
    for source in [
        "use std::thread; fn run(x: u8) -> u8 { thread::scope(|s| {let h=s.spawn(|| x); h.join().unwrap()}) }",
        "use std::thread::scope as enter; fn run() { enter(|scope| {scope.spawn(|| {});}); }",
        "fn run() { std::thread::scope(|s| {let t=s; t.spawn(|| {}).join().unwrap();}); }",
        "fn run() -> u8 { std::thread::spawn(|| 5).join().unwrap() }",
        "use std::thread as pool; fn run() {pool::yield_now(); pool::sleep(std::time::Duration::ZERO);}",
        "use std::thread::available_parallelism as workers; fn run() { let _ = workers(); }",
    ] {
        let pkg = to_rattle(source, "workers", Some("run"), false, None)
            .unwrap_or_else(|e| panic!("{source} {e:?}"));
        let obligations = pkg.report().obligations.join(" ");
        assert!(obligations.contains("thread"), "{source} {obligations}");
        if source.contains("spawn") {
            assert!(obligations.contains("abort"), "{source} {obligations}");
        }
        let rust = to_rust(pkg.file("src/lib.rt").unwrap(), "workers").unwrap();
        checks::compile(rust).unwrap();
        assert!(
            forward::lower(source, Some("run"), true).is_err(),
            "{source}"
        );
    }
}

#[test]
fn builder_handles_and_thread_identity_keep_their_receiver_types() {
    for source in [
        r#"use std::thread::{Builder as Maker, JoinHandle as Worker};
        fn run(input: u8) -> std::io::Result<u8> {
            let builder = Maker::new().name("reader".to_owned()).stack_size(524288);
            let h: Worker<u8> = builder.spawn(move || input)?;
            let _running = !h.is_finished();
            let _same = h.thread().id() == std::thread::current().id();
            Ok(h.join().unwrap())
        }"#,
        r#"use std::thread as pool;
        fn run(x: u8) -> u8 {
            pool::scope(|s| {
                let worker = pool::Builder::new().spawn_scoped(s, || x).expect("start");
                let _ = worker.thread().name();
                worker.join().unwrap()
            })
        }"#,
        r#"type Worker = std::thread::JoinHandle<u8>;
        struct Pool { worker: Worker }
        fn run(pool: &Pool) -> bool { pool.worker.is_finished() }"#,
        r#"use std::thread as pool;
        struct Group<'s, 'env>(&'s pool::Scope<'s, 'env>);
        impl Group<'_, '_> {
            fn start(&self) -> u8 {
                let builder = pool::Builder::new();
                builder.spawn_scoped(self.0, || 7).unwrap().join().unwrap()
            }
        }
        fn run() -> u8 { pool::scope(|s| Group(s).start()) }"#,
        r#"fn run(b: std::thread::Builder) -> std::io::Result<bool> {
            let h = b.spawn(|| ())?;
            let ready = h.is_finished();
            h.join().unwrap();
            Ok(ready)
        }"#,
        "fn run() -> bool { let h = std::thread::spawn(|| 5); h.thread().id() != std::thread::current().id() }",
        "fn run(h: &std::thread::ScopedJoinHandle<'_, u8>) -> bool { h.is_finished() }",
        "fn run(t: &std::thread::Thread) -> std::thread::ThreadId { t.unpark(); t.id() }",
    ] {
        let package = to_rattle(source, "workers", Some("run"), false, None)
            .unwrap_or_else(|e| panic!("{source} {e:?}"));
        let obligations = package.report().obligations.join(" ");
        assert!(obligations.contains("thread"), "{source} {obligations}");
        let rust = to_rust(package.file("src/lib.rt").unwrap(), "workers").unwrap();
        checks::compile(rust).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert!(
            forward::lower(source, Some("run"), true).is_err(),
            "{source}"
        );
    }
}

#[test]
fn builder_methods_do_not_grant_capabilities_to_unrelated_values() {
    for source in [
        "fn run(){ std::thread::Builder::new(1); }",
        "fn run(){ std::thread::current(2); }",
        "fn run(){ std::thread::JoinHandle(2); }",
        "fn run(){ std::thread::Builder::new().spawn(); }",
        "fn run(){ std::thread::Builder::new().spawn_scoped(); }",
        "fn run(){ std::thread::Builder::new().spawn_scoped(1, || ()); }",
        "struct Scope; fn run(s: &Scope){ std::thread::Builder::new().spawn_scoped(s, || ()); }",
        "use std::thread::Scope; fn run<Scope>(s: &Scope){ std::thread::Builder::new().spawn_scoped(s, || ()); }",
        "fn run(s: &std::thread::Scope<'_, u8>){ std::thread::Builder::new().spawn_scoped(s, || ()); }",
        "fn run(){ std::thread::Builder::new().stack_size::<usize>(1); }",
        "fn run(){ std::thread::Builder::new().name(); }",
        "fn run(){ std::thread::current().name(1); }",
        "fn run(){ std::thread::spawn(|| ()).join(1); }",
        "fn run(){ let b = std::thread::Builder::new(); let b = 1u8; b.spawn(|| ()); }",
        "use std::thread::Builder; fn run<Builder>(b: Builder){ b.stack_size(3); }",
        "fn run<T>(h: T){ h.is_finished(); }",
        "fn run<T>(h: T){ h.thread().name(); }",
        "fn run(){ std::thread::Builder::new().spawn(|| ()).is_finished(); }",
        "trait Ext { fn name(self, value: u8); } fn run(){ std::thread::Builder::new().name(3); }",
        "fn run(){ std::thread::scope(|s| { let s = 0; std::thread::Builder::new().spawn_scoped(s, || 1); }); }",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
    }
}

#[test]
fn unrelated_scopes_wrong_calls_and_other_operations_are_rejected() {
    for source in [
        "fn run(){ std::thread::park(); }",
        "fn run(){ std::thread::yield_now(1); }",
        "fn run(){ std::thread::spawn(); }",
        "fn run(){ std::thread::scope(|s, t| {s.spawn(|| {});}); }",
        "fn run(){ std::thread::scope(|s| {s.spawn();}); }",
        "fn run(){ std::thread::scope(|s| {s.spawn::<_,_>(|| {});}); }",
        "fn run(){ std::thread::scope(|s| {let s = 1u8; s.spawn(|| {});}); }",
        "fn run<T>(s:T){ s.spawn(|| {}); }",
        "use std::thread::scope; fn run(scope:fn(fn(u8))) {scope(|s| {s.spawn(|| {});});}",
        "use std::thread::scope as run_in; fn run(){let run_in=|f:fn(u8)|f(0);run_in(|s| {s.spawn(|| {});});}",
        "trait Ext {fn spawn(&self, x:u8);} fn run(){std::thread::scope(|s| {s.spawn(|| {});});}",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
    }
}
