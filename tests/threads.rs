use crabsden::crate_target;
use std::{fs, process::Command};

fn build_and_run(source: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input/src");
    fs::create_dir_all(&input).unwrap();
    fs::write(input.join("main.rt"), source).unwrap();
    let package = crate_target::to_rust(&input.join("main.rt"), "threads_demo", None).unwrap();
    let output = dir.path().join("app");
    package.publish(&output).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(&output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    package.file("src/main.rs").unwrap().to_owned()
}

#[test]
fn scoped_workers_preserve_borrows_order_and_thread_identity() {
    let rust = build_and_run(
        r#"#![deny(unused_imports)]
use std::{cell::Cell, rc::Rc, thread};
use ::std::thread as worker;

fn main() {
    let parent = thread::current().id();
    let mut buffer = [1u8, 2, 3];
    let (a, b) = buffer.split_at_mut(1);
    let local = Rc::new(77);
    let steps = Cell::new(0);
    let (send, receive) = std::sync::mpsc::channel();
    let (remote, (here, output)) = worker::join_with_stack(
        { steps.set(1); 2 * 1024 * 1024 },
        { assert_eq!(steps.get(), 1); steps.set(2); move || {
            a[0] += 9;
            send.send(a[0]).unwrap();
            thread::current().id()
        }},
        { assert_eq!(steps.get(), 2); steps.set(3); || {
            b[1] = receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            (thread::current().id(), local.clone())
        }},
    );
    assert_ne!(remote, parent);
    assert_eq!(here, parent);
    assert_eq!(steps.get(), 3);
    assert_eq!(buffer, [10, 2, 10]);
    assert!(Rc::ptr_eq(&output, &local));

    let ((child, caller), n) = thread::join(
        || ::std::thread::join_with_stack(0, || 23, || 11),
        || 6,
    );
    assert_eq!((child, caller, n), (23, 11, 6));
}
"#,
    );
    assert_eq!(rust.matches("pub mod __rr_threads").count(), 1);
    assert_eq!(rust.matches("crate::__rr_threads::join").count(), 3);
    assert!(rust.contains("unwrap_or_else(|_| abort())"));
}

#[test]
fn scoped_join_returns_the_actual_result_and_imported_pairs_keep_their_types() {
    build_and_run(
        r#"use std::thread::{scope,join as pair};
fn main() {
    let remote = scope(|s| s.spawn(|| Err::<(),u8>(1)).join());
    assert_eq!(remote, Err(1));
    let values = pair::<u8, u8, _, _>(|| 3, || 4);
    assert_eq!(values,(3,4));
    let op = std::thread::join;
    let both = op(|| 8, || 9);
    assert_eq!(both,(8,9));
}"#,
    );
}

#[test]
fn resumes_worker_panic_and_waits_for_child_during_caller_unwind() {
    build_and_run(
        r#"use std::panic::{catch_unwind, panic_any};
use std::sync::atomic::{AtomicBool, Ordering};
fn main() {
    let child = catch_unwind(|| std::thread::join(|| panic_any(13u32), || ()));
    assert_eq!(child.unwrap_err().downcast_ref::<u32>(), Some(&13));
    let finished = AtomicBool::new(false);
    let caller = catch_unwind(|| std::thread::join(
        || finished.store(true, Ordering::SeqCst),
        || panic_any(29u32),
    ));
    assert_eq!(caller.unwrap_err().downcast_ref::<u32>(), Some(&29));
    assert!(finished.load(Ordering::SeqCst));
}
"#,
    );
}

#[test]
fn custom_module_and_local_alias_are_untouched() {
    let source = r#"mod custom {
    pub fn join(a: u8, b: u8) -> u8 { b - a }
}
mod std {
    pub mod thread {
        pub fn join(a: u8, b: u8) -> u8 { a + b }
    }
}
fn main() {
    use custom as thread;
    let a = thread::join(7, 10);
    let b = std::thread::join(7, 10);
    assert_eq!((a, b), (3, 17));
}
"#;
    assert_eq!(build_and_run(source), source);
}
