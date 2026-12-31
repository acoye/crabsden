use crabsden::{crate_target, reverse::project};
use std::{fs, process::Command};

const WAIT: &str = r#"
use core::future::Future;
use core::task::{Context, Poll, Waker};
#[derive(Drop)]
struct Tick(u8, usize);
impl Future for Tick {
    type Output = u8;
    fn poll(&pin mut self, _: &mut Context<'_>) -> Poll<u8> {
        let address = core::ptr::from_ref(&*self).addr();
        if self.1 != 0 && self.1 != address { return Poll::Ready(88); }
        self.1 = address;
        if self.0 == 0 { return Poll::Ready(9); }
        self.0 -= 1;
        Poll::Pending
    }
    fn finish(pin self) {}
}
"#;

#[test]
fn polling_reuses_a_pinned_frame_and_cancellation_drops_it_once() {
    let source = format!(
        "{WAIT}{}",
        r#"
use std::cell::Cell;
struct Count<'a>(&'a Cell<u8>);
impl Drop for Count<'_> {
    fn drop(&mut self) { self.0.set(self.0.get() + 1); }
}
async fn complete(count: &Cell<u8>, done: &Cell<bool>) -> u8
    canceled { done.new ≡ done.old }
{
    let _guard = Count(count);
    let cell = 2u8;
    let borrowed = &cell;
    let value = Tick(2, 0).await;
    done.set(true);
    value + *borrowed
}
fn once<F: Future>(job: &pin mut F) -> Poll<F::Output> {
    F::poll(job, &mut Context::from_waker(Waker::noop()))
}
fn bounded<F: Future + Drop>(mut times: usize, mut job: F) -> Option<F::Output> {
    while times > 0 {
        if let Poll::Ready(found) = once(&pin mut job) { return Some(found); }
        times -= 1;
    }
    None
}
fn wait<F: Future + Drop>(mut task: F) -> F::Output {
    loop {
        if let Poll::Ready(answer) = once(&pin mut task) { return answer; }
    }
}
fn main() {
    let count = Cell::new(0);
    let done = Cell::new(false);
    assert_eq!(bounded(2, complete(&count, &done)), None);
    assert_eq!((count.get(), done.get()), (1, false));
    assert_eq!(bounded(3, complete(&count, &done)), Some(11));
    assert_eq!((count.get(), done.get()), (2, true));
    let answer = wait(async move { Tick(3, 0).await });
    assert_eq!(answer, 9);
}
"#
    );
    let projected = project(&source).unwrap();
    assert_eq!(projected.rust.matches("::core::pin::pin!(job)").count(), 1);
    assert_eq!(projected.rust.matches("::core::pin::pin!(task)").count(), 1);
    assert!(projected.rust.contains("job: ::core::pin::Pin<& mut F>"));
    let finish = projected
        .erasures
        .iter()
        .find(|e| e.kind == "future-finish")
        .unwrap();
    assert_eq!(&source[finish.start..finish.end], "fn finish(pin self) {}");
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input/src");
    fs::create_dir_all(&input).unwrap();
    fs::write(input.join("main.rt"), source).unwrap();
    let pkg = crate_target::to_rust(&input.join("main.rt"), "ticks", None).unwrap();
    let output = dir.path().join("app");
    pkg.publish(&output).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn rejects_moved_shadowed_captured_or_out_of_order_parameters() {
    for case in [
        "fn f(mut p: F){ consume(p); poll(&pin mut p); }",
        "fn f(mut p: F){ let mut p = task(); loop { poll(&pin mut p); } }",
        "fn f(mut p: F){ let run = || poll(&pin mut p); }",
        "fn f(mut p: F){ log!(p); poll(&pin mut p); }",
        "fn f(mut p: F, later: T){ poll(&pin mut p); }",
        "fn f(p: F){ poll(&pin mut p); }",
        "fn f(mut p: F){ poll(&pin mut p.field); }",
        "async fn f(mut p: F){ poll(&pin mut p); }",
        "fn f(pin self) {}",
    ] {
        assert_eq!(project(case).unwrap_err().code, "pin-borrow", "{case}");
    }
}

#[test]
fn empty_finish_requires_the_standard_future_and_no_drop_glue() {
    for unsupported in [
        WAIT.replace("finish(pin self) {}", "finish(pin self) { cleanup(); }"),
        WAIT.replace(
            "finish(pin self) {}",
            "finish(pin self) { unsafe { extra(); } }",
        ),
        WAIT.replace("finish(pin self)", "finish(pin self) ensures { true }"),
        WAIT.replace("core::future", "custom"),
        WAIT.replace("&pin mut self", "&mut self"),
        WAIT.replace("pin self", "self"),
        format!("use custom::*; {WAIT}"),
        format!("mod core {{}} {WAIT}"),
        format!("#![dialect(Rust)] {WAIT}"),
    ] {
        assert!(project(&unsupported).is_err(), "{unsupported}");
    }
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src");
    fs::create_dir(&input).unwrap();
    let src = format!("{WAIT} impl Drop for Tick {{ fn drop(&mut self) {{}} }}");
    fs::write(input.join("lib.rt"), src).unwrap();
    let err = crate_target::to_rust(&input.join("lib.rt"), "nontrivial", None).unwrap_err();
    assert_eq!(err.code, "rustc", "{err:?}");
}
