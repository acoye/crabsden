//! Only the synthetic child changes its mask and receives a signal.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use crabsden::crate_target;
use rustix::process::{Pid, Signal, kill_process};
use std::{
    fs,
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[test]
fn signal_numbers_use_the_source_abi() {
    use crabsden_unix::signal::Signal;
    for (signal, number) in [
        (Signal::Hangup, 1),
        (Signal::Interrupt, 2),
        (Signal::Quit, 3),
        (Signal::User1, 10),
        (Signal::User2, 12),
        (Signal::Terminate, 15),
        (Signal::WindowChange, 28),
    ] {
        assert_eq!(signal.number(), number);
        assert_eq!(Signal::from_number(number), Some(signal));
    }
    for number in [0, 9, 30, u32::MAX] {
        assert_eq!(Signal::from_number(number), None);
    }
}

#[test]
fn subscriptions_precede_launch_and_workers_inherit_the_full_mask() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src/main.rt");
    fs::create_dir(input.parent().unwrap()).unwrap();
    fs::write(
        &input,
        r#"
use std::thread;
use std::signal::{Signals, Signal};
fn late() -> bool {
    Signals::new(&[Signal::Quit]).is_err()
}
fn main() -> u8 {
    let listener = Signals::new(&[Signal::User1]).unwrap();
    let other = Signals::new(&[Signal::User2]).unwrap();
    drop(other);
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn_detached(move || {
        tx.send(late()).unwrap();
        loop { thread::park(); }
    });
    if !rx.recv().unwrap() || !late() { return 64; }
    println!("subscribed");
    listener.wait().unwrap().number() as u8
}
"#,
    )
    .unwrap();
    let package = crate_target::to_rust(&input, "listen", None).unwrap();
    let report = package.report().crate_target.as_ref().unwrap();
    assert!(report.unix_runtime);
    assert_eq!(report.files["src/main.rt"].signal_adaptations, Some(1));
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("sigwait"))
    );
    let root = dir.path().join("package");
    package.publish(&root).unwrap();
    let target = dir.path().join("target");
    let build = Command::new(env!("CARGO"))
        .current_dir(root)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", &target)
        .args(["build", "--locked", "--offline", "--quiet"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");

    let mut child = Command::new(target.join("debug/listen"))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = Pid::from_child(&child);
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        if output.read_line(&mut line).is_ok() {
            let _ = tx.send(line);
        }
    });
    let bound = Duration::from_secs(5);
    let ready = rx.recv_timeout(bound).is_ok_and(|s| s == "subscribed\n");
    // User2 must remain blocked even though its subscription was dropped.
    // User1 must still be blocked after adding User2, in both threads.
    if ready && kill_process(pid, Signal::USR2).is_ok() && kill_process(pid, Signal::USR1).is_ok() {
        let start = Instant::now();
        while start.elapsed() < bound {
            if let Some(status) = child.try_wait().unwrap() {
                assert_eq!(status.code(), Some(10), "{status}");
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    let _ = child.kill();
    panic!(
        "listener failed to synchronize or finish: {:?}",
        child.wait()
    );
}
