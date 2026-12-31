#[path = "../src/crate_target/tls_runtime/support.rs"]
mod runtime;

use runtime::{Key, worker};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{
    Arc, Barrier,
    atomic::{AtomicUsize, Ordering},
};
use std::thread;

struct Hook(Box<dyn Fn()>);

impl Drop for Hook {
    fn drop(&mut self) {
        (self.0)();
    }
}

fn record(events: &Rc<RefCell<String>>, ch: char) -> Hook {
    let events = events.clone();
    Hook(Box::new(move || events.borrow_mut().push(ch)))
}

#[test]
fn initializer_sees_the_first_write_and_runs_only_once() {
    static NUMBER: Key<Option<u32>> = Key::new(1);
    let replace = |value| {
        NUMBER.replace(Some(value)).unwrap_or_else(|| {
            assert_eq!(NUMBER.replace(Some(Some(12))), Some(None));
            Some(4)
        })
    };
    assert_eq!(replace(None), Some(4));
    assert_eq!(replace(None), Some(12));
    assert_eq!(replace(Some(9)), None);
}

#[test]
fn first_registration_orders_ties_even_when_empty() {
    static A: Key<Hook> = Key::new(4);
    static B: Key<Hook> = Key::new(4);
    static C: Key<Hook> = Key::new(u64::MAX);
    static D: Key<Hook> = Key::new(0);
    const TOP: u64 = C.stage();
    assert_eq!(TOP, u64::MAX);
    for (first, second, expected) in [(&A, &B, "xcbad"), (&B, &A, "xcabd")] {
        thread::spawn(move || {
            let events = Rc::new(RefCell::new(String::new()));
            let result = worker(|| {
                assert!(first.replace(None).is_none());
                C.replace(Some(record(&events, 'c')));
                second.replace(Some(record(&events, 'x')));
                D.replace(Some(record(&events, 'd')));
                A.replace(Some(record(&events, 'a')));
                B.replace(Some(record(&events, 'b')));
                assert_eq!(&*events.borrow(), "x");
                17
            });
            assert_eq!(result, 17);
            assert_eq!(&*events.borrow(), expected);
        })
        .join()
        .unwrap();
    }
}

#[test]
fn callbacks_can_register_peers_and_lower_stages_and_read_plain_data() {
    static DATA: Key<u32> = Key::new(7);
    static MISSED: Key<Hook> = Key::new(6);
    static START: Key<Hook> = Key::new(5);
    static PEER: Key<Hook> = Key::new(5);
    static END: Key<Hook> = Key::new(1);

    let count = Arc::new(AtomicUsize::new(0));
    let watch = count.clone();
    thread::spawn(move || {
        let events = Rc::new(RefCell::new(String::new()));
        worker(|| {
            DATA.replace(Some(23));
            let log = events.clone();
            START.replace(Some(Hook(Box::new(move || {
                assert_eq!(DATA.replace(None), Some(23));
                let watch = watch.clone();
                MISSED.replace(Some(Hook(Box::new(move || {
                    watch.fetch_add(1, Ordering::SeqCst);
                }))));
                END.replace(Some(record(&log, 'z')));
                worker(|| {
                    PEER.replace(Some(record(&log, 'b')));
                });
                log.borrow_mut().push('a');
            }))));
        });
        assert_eq!(&*events.borrow(), "abz");
        let skipped = MISSED.replace(None).unwrap();
        MISSED.replace(Some(skipped));
    })
    .join()
    .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[test]
fn unwrapped_threads_skip_cleanup_and_workers_isolate_non_send_values() {
    static VALUE: Key<Rc<usize>> = Key::new(1);
    static OBSERVER: Key<Hook> = Key::new(1);
    let count = Arc::new(AtomicUsize::new(0));
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        for value in 0..2 {
            let count = count.clone();
            let barrier = &barrier;
            scope.spawn(move || {
                let body = || {
                    let old = VALUE.replace(Some(Rc::new(value)));
                    barrier.wait();
                    assert!(old.is_none());
                    assert_eq!(*VALUE.replace(None).unwrap(), value);
                    OBSERVER.replace(Some(Hook(Box::new(move || {
                        count.fetch_add(1, Ordering::SeqCst);
                    }))));
                };
                if value == 0 { body() } else { worker(body) }
            });
        }
    });
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn worker_unwinds_after_cleanup_with_original_payload() {
    static A: Key<Hook> = Key::new(3);
    let count = Arc::new(AtomicUsize::new(0));
    let watch = count.clone();
    let error = thread::spawn(move || {
        worker(|| {
            A.replace(Some(Hook(Box::new(move || {
                watch.fetch_add(1, Ordering::SeqCst);
            }))));
            std::panic::panic_any(71_u32)
        })
    })
    .join()
    .unwrap_err();
    assert_eq!(error.downcast_ref::<u32>(), Some(&71));
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[cfg(unix)]
#[test]
fn touching_a_destroyed_key_aborts() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    static TARGET: Key<Hook> = Key::new(2);
    static LATER: Key<Hook> = Key::new(1);
    const MODE: &str = "CRABSDEN_TEST_TLS_ABORT";
    if let Some(mode) = std::env::var_os(MODE) {
        let callback = Hook(Box::new(|| {
            TARGET.replace(None);
        }));
        worker(|| {
            if mode == "empty" {
                TARGET.replace(None);
                LATER.replace(Some(callback));
            } else {
                TARGET.replace(Some(callback));
            }
        });
        return;
    }
    for mode in ["empty", "self"] {
        let status = Command::new("/bin/sh")
            .args(["-c", r#"ulimit -c 0 && exec "$@""#, "tls-test"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "touching_a_destroyed_key_aborts"])
            .env(MODE, mode)
            .output()
            .unwrap()
            .status;
        assert_eq!(status.signal(), Some(6), "{mode}: {status}");
        assert!(!status.core_dumped());
    }
}
