use crabsden::{Result, crate_target, package::Package};
use std::{fs, path::Path, process::Command};

const STORAGE: &str = "
    pub struct Envelope<A>(Vec<A>, *mut u8);
    unsafe impl<A> Send for Envelope<A> where Vec<A>: Send {}
";

const TRAITS: &str = "
    pub trait Map<Key> { type Output; }
    pub trait Source: Map<Self, Output = i16> + Sync {}
    pub trait Inspect {
        fn inspect(&self) -> i16 where Self: Sync;
        fn total(&self) -> i16 where Self: Sync { self.inspect() + 1 }
    }
    pub struct Counter(pub std::cell::Cell<i16>);
    impl Inspect for Counter {
        fn inspect(&self) -> i16 where Self: Sync { self.0.get() }
    }
    impl Inspect for Box<dyn Source> {
        fn inspect(&self) -> i16 where Self: Sync { 41 }
    }
";

fn project(text: &str) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    fs::write(&input, text).unwrap();
    crate_target::to_rust(&input, "inspectors", None)
}

fn compile(dir: &Path, body: &str) -> std::process::Output {
    fs::write(
        dir.join("client.rs"),
        format!(
            "#[path=\"out/src/lib.rs\"] mod inspectors; use inspectors::*; fn main() {{ {body} }}"
        ),
    )
    .unwrap();
    Command::new("rustc")
        .current_dir(dir)
        .args([
            "--edition=2024",
            "--forbid=unsafe_code",
            "client.rs",
            "-o",
            "client",
        ])
        .output()
        .unwrap()
}

#[test]
fn rust_checks_concrete_equality_transfer_and_method_calls() {
    let source = format!("{STORAGE}{TRAITS}");
    let pkg = project(&source).unwrap();
    let report = pkg.report().crate_target.as_ref().unwrap();
    let file = &report.files[&report.root];
    assert_eq!(file.dyn_trait_adaptations, Some(3));
    let edits = &file.memory_edits;
    assert_eq!(edits.len(), 2);
    assert_eq!(&source[edits[0].range.clone()], "*mut u8");
    assert_eq!(edits[1].operation, "checked-auto-trait");
    assert!(!pkg.file("src/lib.rs").unwrap().contains("unsafe"));
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    pkg.publish(&out).unwrap();
    crate_target::to_rattle_workspace(&out, &out, None, false, false).unwrap();
    let build = compile(
        dir.path(),
        "
        fn transfer<T: Send>() {}
        transfer::<Envelope<Counter>>();
        use std::sync::atomic::{AtomicU8, Ordering};
        static DROPS: AtomicU8 = AtomicU8::new(0);
        struct Sensor;
        impl Drop for Sensor {
            fn drop(&mut self) { DROPS.fetch_add(1, Ordering::SeqCst); }
        }
        impl Map<Sensor> for Sensor { type Output = i16; }
        impl Source for Sensor {}
        let sensor: Box<dyn Source> = Box::new(Sensor);
        assert_eq!(sensor.total(), 42);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        drop(sensor);
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        let failed = std::panic::catch_unwind(|| {
            let _sensor: Box<dyn Source> = Box::new(Sensor);
            std::panic::resume_unwind(Box::new(7u8));
        });
        assert_eq!(failed.unwrap_err().downcast_ref::<u8>(), Some(&7));
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
    ",
    );
    assert!(build.status.success(), "{build:?}");
    assert!(
        Command::new(dir.path().join("client"))
            .status()
            .unwrap()
            .success()
    );
    for (body, code) in [
        (
            "fn transfer<T: Send>() {} transfer::<Envelope<std::rc::Rc<u8>>>();",
            "E0277",
        ),
        ("fn share<T: Sync>() {} share::<Envelope<i32>>();", "E0277"),
        ("Counter(std::cell::Cell::new(0)).inspect();", "E0277"),
        ("Counter(std::cell::Cell::new(0)).total();", "E0277"),
        (
            "struct Bad; impl Map<Bad> for Bad {type Output = i32;} impl Source for Bad {}",
            "E0271",
        ),
        ("struct Bad; impl Source for Bad {}", "E0277"),
    ] {
        let rejected = compile(dir.path(), body);
        assert!(
            !rejected.status.success() && String::from_utf8_lossy(&rejected.stderr).contains(code),
            "{rejected:?}"
        );
    }
}

#[test]
fn no_live_pointer_or_unchecked_bound() {
    for s in [
        STORAGE.replace("*mut u8", "pub *mut u8"),
        STORAGE.replace("Vec<A>: Send", "Vec<A>: Sync"),
        STORAGE.replace(" where Vec<A>: Send", ""),
        STORAGE.replace("unsafe impl", "#[cfg(unix)] unsafe impl"),
        format!("{STORAGE} fn read(s: Envelope<u8>) -> *mut u8 {{ s.1 }}"),
        format!(
            "{STORAGE} fn make() {{ let _ = r#Envelope::<u16>(Vec::new(), std::ptr::null_mut()); }}"
        ),
        format!("{STORAGE} mod inner {{}}"),
        format!("{STORAGE} use std::rc::Rc as Vec;"),
        format!("{STORAGE} unsafe fn other() {{}}"),
    ] {
        assert!(project(&s).is_err(), "{s}");
    }
}

#[test]
fn no_impl_only_predicate_erasure_or_broader_bridge() {
    for s in [
        TRAITS.replacen(" where Self: Sync;", ";", 1),
        TRAITS.replace("type Output;", "type Output; fn read(&self);"),
        TRAITS.replace("Map<Self,", "Map<&Self,"),
        TRAITS.replace("i16> + Sync", "i16> + Sync + Send"),
        format!("{TRAITS} fn consume<T: Source>(_: T) {{}}"),
        format!("{TRAITS} trait Sync {{}}"),
        format!("{TRAITS} mod __rr_dyn_bound {{}}"),
    ] {
        assert!(project(&s).is_err(), "{s}");
    }
}
