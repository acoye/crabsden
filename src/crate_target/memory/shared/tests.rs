use crate::{crate_target::memory, reverse};
use std::{fs, process::Command};

fn owner(decl: &str, params: &str, ty: &str, marker: &str) -> String {
    format!(
        "{decl}
        unsafe impl{params} Owns for {ty} {{
            ghost Value = {{ Unit }};
            ghost decode = {{ sample.read }};
            ghost definition = {{ sample.rep }};
        }}
        unsafe impl{params} {marker} for {ty} {{}}
    "
    )
}

fn branded() -> String {
    let mut s = "use core::marker::{Owns, PhantomData};".to_owned();
    s += &owner(
        "struct Voucher<K>(u16, PhantomData<*mut K>);",
        "<K>",
        "Voucher<K>",
        "Send",
    );
    s += "fn create<K>() -> Voucher<K> ensures { valid result } { Voucher(17, PhantomData) }";
    s
}

#[test]
fn rust_checks_transfer_invariance_and_sharing() {
    let input = branded();
    let (body, edits) = memory::prepare(&input, false).unwrap();
    let projected = reverse::project(&body).unwrap();
    assert_eq!(projected.erasures[0].start, input.find("ensures").unwrap());
    assert_eq!(
        edits.iter().map(|e| e.operation).collect::<Vec<_>>(),
        [
            "owns-import",
            "invariant-send-brand",
            "owns-impl",
            "checked-auto-trait"
        ]
    );
    let temp = tempfile::tempdir().unwrap();
    let compile = |extra: &str| {
        fs::write(
            temp.path().join("lib.rs"),
            format!("{}\n{extra}", projected.rust),
        )
        .unwrap();
        Command::new("rustc")
            .current_dir(temp.path())
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--emit=metadata",
                "--forbid=unsafe_code",
                "lib.rs",
            ])
            .output()
            .unwrap()
    };
    let success =
        compile("fn validate(){ fn send<T: Send>(_:T){} send(create::<std::rc::Rc<u8>>()); }");
    assert!(success.status.success(), "{success:?}");
    for (extra, expected) in [
        (
            "fn validate(){ fn share<T: Sync>(){} share::<Voucher<u16>>(); }",
            "E0277",
        ),
        (
            "fn shorten<'a>(v: Voucher<&'static u16>) -> Voucher<&'a u16> {v}",
            "invariant",
        ),
    ] {
        let rejected = compile(extra);
        assert!(
            !rejected.status.success()
                && String::from_utf8_lossy(&rejected.stderr).contains(expected),
            "{rejected:?}"
        );
    }
}

#[test]
fn rejects_addresses_escaping_fields_and_ambiguous_impls() {
    let s = branded();
    for bad in [
        s.replace("PhantomData<*mut K>", "*mut K"),
        s.replace("u16, PhantomData", "*mut u8, PhantomData"),
        s.replace("u16, PhantomData", "u16, pub PhantomData"),
        s.replace("u16, PhantomData", "u16, #[cfg(test)] PhantomData"),
        s.replace("Send for", "Sync for"),
        s.replace(
            "Send for Voucher<K> {}",
            "Send for Voucher<K> {fn custom(){}}",
        ),
        s.replace("unsafe impl<K> Send", "#[cfg(unix)] unsafe impl<K> Send"),
        format!("use another::Send;{s}"),
        format!("mod r#core {{}} {s}"),
        format!("{s} unsafe impl<K> Send for Voucher<K> {{}}"),
        format!("{s} fn extra() {{ unsafe {{ fire() }} }}"),
    ] {
        assert!(reverse::module_syntax(&bad, false).is_err(), "{bad}");
    }
}

fn handshake() -> String {
    let mut s = "use std::thread; use core::marker::Owns;
        use std::sync::atomic::{AtomicU16,Ordering}; use std::cell::UnsafeCell;"
        .to_owned();
    for (item, ty, marker) in [
        ("struct Beacon(AtomicU16);", "Beacon", "Sync"),
        ("struct Permit {}", "Permit", "Send"),
        ("struct Record(UnsafeCell<u8>);", "Record", "Sync"),
    ] {
        s += &owner(item, "", ty, marker);
    }
    s += "
        fn init() -> (Beacon, Beacon, Record, Permit, Permit) {
            let p = Beacon(AtomicU16::new(0));
            let q = Beacon(AtomicU16::new(0));
            (p, q, Record(UnsafeCell::new(0)), Permit {}, Permit {})
        }
        fn attempt(out: &Beacon, input: &Beacon, buf: &Record, grant: Permit) {
            let Permit {} = grant;
            out.0.store(1, Ordering::SeqCst);
            if input.0.load(Ordering::SeqCst) == 0 { unsafe { *buf.0.get() += 1 }; }
        }
        fn finish(p: Beacon, q: Beacon, rec: Record) -> u8 {
            p.0.into_inner(); q.0.into_inner(); rec.0.into_inner()
        }
        fn main() -> u8 {
            let (n,s,r,a,b) = init();
            thread::join(|| { attempt(&n,&s,&r,a) }, || { attempt(&s,&n,&r,b) });
            finish(n,s,r)
        }";
    s
}

#[test]
fn opposite_flags_keep_the_original_checks_and_arithmetic() {
    let s = handshake();
    let (body, edits) = memory::prepare(&s, false).unwrap();
    let rust = reverse::project(&body).unwrap().rust;
    assert!(!rust.contains("unsafe"));
    assert_eq!(rust.matches("Ordering::SeqCst").count(), 2);
    assert_eq!(
        edits
            .iter()
            .filter(|e| e.operation == "checked-auto-trait")
            .count(),
        3
    );
    assert!(rust.contains("byte.store(byte.load(Relaxed) + 1, Relaxed)"));
    assert!(rust.contains("finish(n,s,r)"));
}

#[test]
fn weaker_ordering_aliases_extra_actions_or_escape_are_rejected() {
    let s = handshake();
    for bad in [
        s.replace("load(Ordering::SeqCst)", "load(Ordering::Acquire)"),
        s.replace("store(1, Ordering::SeqCst)", "store(1, Ordering::Release)"),
        s.replace("attempt(&s,&n", "attempt(&n,&s"),
        s.replace("attempt(&s,&n", "attempt(&s,&s"),
        s.replace("input.0.load", "out.0.load"),
        s.replace("+= 1", "+= 2"),
        s.replace("unsafe { *buf", "unsafe { log(); *buf"),
        s.replace("struct Record", "pub struct Record"),
        s.replace("std::thread", "other::thread"),
        format!("{s} fn leak(r: &Record) -> *mut u8 {{r.0.get()}}"),
        format!("{s} fn __rr_increment() {{}}"),
    ] {
        assert!(reverse::module_syntax(&bad, false).is_err(), "{bad}");
    }
}
