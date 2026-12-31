use crabsden::{Result, crate_target, package::Package};
use std::{fs, process::Command};

const SOURCE: &str = r#"
use std::alloc::Global;
use std::alloc::Allocator;
use core::operations::{store, load};
use core::operations::{align_of, size_of};
use arena::Arena;

fn relay<V, H: Allocator>(mut packet: V, spare: &H, heap: &H) -> V
    ensures { result ≡ packet }
{
    unsafe {
        let boundary = align_of::<V>();
        let width = size_of::<V>();
        let Ok(start) = heap.allocate(width, boundary) else { return packet; };
        let Ok(next) = heap.reallocate(start, width, width, boundary) else { return packet; };
        let Ok(end) = heap.reallocate(next, width, width, boundary) else { return packet; };
        store(end as *mut V, packet);
        packet = load(end as *mut V);
        heap.deallocate(end, width, boundary);
        packet
    }
}

#[derive(Drop)]
struct Message<V, H: Allocator>(u32, Box<V, H>);

fn retain<H: Allocator + Drop>(pool: H, p: &mut u32) {
    let owned = Message(8, Box::new_in(p, pool));
    drop(owned);
}

pub fn process(n: usize, p: &mut u32) -> u32 {
    let Ok(mut pool) = Arena::new_in(n, Global) else { return 12 };
    retain(&*pool, p);
    pool.reset();
    let pending = Box::new_in(19u16, &*pool);
    drop(pending);
    relay(42, &Global, &Global)
}
"#;

fn translate(text: &str) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    fs::write(&input, text).unwrap();
    crate_target::to_rust(&input, "packets", None)
}

// Only the original fixture above is compiled with this local observer.
const OBSERVER: &str = r#"
use std::cell::RefCell;
use __rr_heap::Slot;
struct Audit<'a>(&'a RefCell<Vec<char>>, usize);
impl Allocator for Audit<'_> {
    fn get<T>(&self, bytes:usize, align:usize) -> Result<Slot<T>,()> {
        assert_eq!((bytes,align), (size_of::<T>(),align_of::<T>()));
        self.0.borrow_mut().push('a');
        if self.0.borrow().len()==self.1 { Err(()) }
        else { Global.get(bytes,align) }
    }
    fn deallocate<T>(&self, block:Slot<T>, bytes:usize, align:usize) {
        self.0.borrow_mut().push('d');
        Global.deallocate(block,bytes,align);
    }
}
struct Ticket<'a>(&'a RefCell<Vec<char>>);
impl Drop for Ticket<'_> {
    fn drop(&mut self) { self.0.borrow_mut().push('v'); }
}
impl Drop for Audit<'_> {
    fn drop(&mut self) { self.0.borrow_mut().push('h'); }
}
fn main() {
    let mut tag = 3;
    assert_eq!(process(32, &mut tag), 42);
    assert_eq!(process(usize::MAX, &mut tag), 12);
    assert_eq!(tag, 3);

    let unused = RefCell::new(Vec::new());
    let other = Audit(&unused, 0);
    for (stop, trace) in [(0,"aadadd"), (1,"a"), (2,"aa"), (4,"aada")] {
        let log = RefCell::new(Vec::new());
        let provider = Audit(&log, stop);
        let receipt = relay(Ticket(&log), &other, &provider);
        assert!(unused.borrow().is_empty());
        assert_eq!(log.borrow().iter().collect::<String>(), trace);
        drop(receipt);
        assert_eq!(log.borrow().last(), Some(&'v'));
    }
    let log = RefCell::new(Vec::new());
    drop(Box::new_in(Ticket(&log), Audit(&log, 0)));
    assert_eq!(*log.borrow(), ['a','v','d','h']);

    let mut pool = Arena::new_in(2,Global).unwrap();
    let loan = &*pool;
    let item = loan.get::<u8>(1,1).unwrap();
    loan.deallocate(item,1,1);
    drop(Box::new_in((), loan));
    drop(Box::new_in(6u8, loan));
    assert!(loan.get::<u8>(1,1).is_err());
    pool.reset();
    let again = &*pool;
    assert!(again.get::<[u8;2]>(2,1).is_ok());
    assert!(again.get::<u8>(1,1).is_err());
}
"#;

#[test]
fn transfer_preserves_owner_failure_paths_destructor_order_and_bump_charges() {
    let package = translate(SOURCE).unwrap();
    let rust = package.file("src/lib.rs").unwrap();
    assert!(!rust.contains("unsafe"));
    let target = package.report().crate_target.as_ref().unwrap();
    let report = &target.files[&target.root];
    assert_eq!(
        report
            .memory_edits
            .iter()
            .filter(|e| e.operation == "slot-resize")
            .count(),
        2
    );
    assert!(report.erasures.iter().all(|e| {
        report
            .memory_edits
            .iter()
            .all(|m| m.range.end <= e.start || e.end <= m.range.start)
    }));
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|s| s.contains("Global resize"))
    );
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    package.publish(&out).unwrap();
    let back = dir.path().join("back");
    crate_target::to_rattle(&out, "packets", false, None)
        .unwrap()
        .publish(&back)
        .unwrap();
    let restored = crate_target::to_rust(&back, "packets", None).unwrap();
    assert_eq!(restored.file("src/lib.rs").unwrap().trim(), rust.trim());
    fs::write(dir.path().join("probe.rs"), format!("{rust}\n{OBSERVER}")).unwrap();
    let result = Command::new("rustc")
        .current_dir(dir.path())
        .args([
            "--edition=2024",
            "--forbid=unsafe_code",
            "probe.rs",
            "-o",
            "probe",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(
        Command::new(dir.path().join("probe"))
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn generic_single_reservation_needs_no_concrete_heap() {
    let request = r#"
        use core::operations::{align_of, size_of, store, load};
        use std::alloc::Allocator;
        pub fn move_one<'s,E,P:Allocator>(mut item:E, bank:&'s P) -> E {
            unsafe {
                let n=size_of::<E>();
                let a=align_of::<E>();
                let Ok(p)=bank.allocate(n,a) else {return item};
                store(p as *mut E,item);
                item=load(p as *mut E);
                bank.deallocate(p,n,a);
                item
            }
        }
    "#;
    let package = translate(request).unwrap();
    let rust = package.file("src/lib.rs").unwrap();
    assert!(rust.contains("bank.get") && rust.contains("bank.deallocate"));
    assert!(!rust.contains("unsafe"));
}

#[test]
fn rejects_aliases_mismatched_layouts_order_violations_and_live_reset() {
    for changed in [
        SOURCE.replace("std::alloc::Allocator", "other::Allocator"),
        SOURCE.replace("heap.reallocate", "spare.reallocate"),
        SOURCE.replace("heap.deallocate", "spare.deallocate"),
        SOURCE.replace("start, width, width", "start, boundary, width"),
        SOURCE.replace("next, width, width", "next, width, boundary"),
        SOURCE.replace("end, width, boundary", "end, width, width"),
        SOURCE.replace("load(end", "load(start"),
        SOURCE.replace("as *mut V", "as *mut H"),
        SOURCE.replace("packet = load", "escape(end); packet = load"),
        SOURCE.replace(
            "store(end",
            "heap.deallocate(end, width, boundary); store(end",
        ),
        SOURCE.replace("return packet;", "return other();"),
        SOURCE.replace("let Ok(end)", "let Ok(next)"),
        SOURCE.replace("let width", "let heap"),
        SOURCE.replace("drop(pending);", "pool.reset(); drop(pending);"),
        SOURCE.replace("drop(pending);", "drop(pending); drop(pending);"),
        SOURCE.replace("drop(pending);", "inspect!(pending);"),
        format!("{SOURCE}\nfn rogue(p: *mut u32) {{ unsafe {{ *p=4; }} }}"),
        format!("{SOURCE}\nstruct Box(u16);"),
    ] {
        assert_ne!(changed, SOURCE);
        assert!(translate(&changed).is_err(), "{changed}");
    }
}
