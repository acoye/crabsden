use crabsden::crate_target;
use std::{fs, process::Command};

fn run(source: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src");
    fs::create_dir(&input).unwrap();
    fs::write(input.join("main.rt"), source).unwrap();
    let pkg = crate_target::to_rust(dir.path(), "slot_demo", None).unwrap();
    let output = dir.path().join("app");
    pkg.publish(&output).unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    pkg.file("src/main.rs").unwrap().to_owned()
}

#[test]
fn dependency_reports_slot_obligations_to_the_consumer() {
    let dir = tempfile::tempdir().unwrap();
    for (name, source) in [
        (
            "holder",
            "pub fn size() -> usize { std::slot::Slots::<u8>::new().capacity() }",
        ),
        ("sample", "pub fn size() -> usize { holder::size() }"),
    ] {
        let src = dir.path().join(name).join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("lib.rt"), source).unwrap();
    }
    let pkg = crate_target::with_dependencies(
        &dir.path().join("sample"),
        "sample",
        None,
        &std::collections::BTreeMap::from([("holder".into(), dir.path().join("holder"))]),
    )
    .unwrap();
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.starts_with("holder: Slot storage"))
    );
}

#[test]
fn occupancy_moves_overwrites_and_destruction() {
    let rust = run(r#"
use ::std::slot::Slots as Reserve;
use std::cell::Cell;
use std::panic::catch_unwind;

struct Token<'a>(&'a Cell<u32>, u8);
impl Drop for Token<'_> {
    fn drop(&mut self) { self.0.set(self.0.get()+1); }
}
mod child {
    use std::slot::Slots;
    pub fn first<T>(block: &Slots<T>) -> &T { block.at(0) }
}
fn main(){
    let count = Cell::new(0);
    let mut store = Reserve::with_capacity(4);
    store.put(0,Token(&count,1));
    store.put(0,Token(&count,2));
    store.at_mut(0).1 += 1;
    assert_eq!(child::first(&store).1,3);
    store.as_mut_slice()[2].put(Token(&count,7));
    assert_eq!(store.as_slice().len(),4);
    assert_eq!(store.as_slice()[2].get().1,7);
    store.as_mut_slice()[2].clear();
    assert_eq!(count.get(),1);
    let old = store.take(0);
    store.put(1,Token(&count,4));
    let mut store = store.vacated();
    assert_eq!(store.capacity(),4);
    store.put(0,old);
    store.put(3,Token(&count,9));
    let values = store.into_vec(1);
    assert_eq!(values[0].1,3);
    assert_eq!(count.get(),1);
    drop(values);
    let mut full = std::slot::from_array([Token(&count,8)]);
    full[0].get_mut().1 = 11;
    assert_eq!(full[0].get().1,11);
    drop(full);
    let blank: [std::slot::Slot<u32>; 0] = std::slot::empty_array();
    assert!(blank.is_empty());
    assert_eq!(count.get(),2);
    let mut zero = Reserve::new().vacated();
    assert_eq!(zero.capacity(),0);
    assert!(catch_unwind(move || zero.put(0,())).is_err());
    assert!(catch_unwind(|| Reserve::<u8>::with_capacity(1).take(0)).is_err());
    assert!(catch_unwind(|| Reserve::<u8>::with_capacity(1).into_vec(1)).is_err());
    assert!(catch_unwind(|| {
        let mut v = Reserve::with_capacity(1);
        v.put(0,1);
        v.vacated().take(0)
    }).is_err());
}
"#);
    assert_eq!(rust.matches("pub mod __rr_slot").count(), 1);
    assert!(!rust.contains("unsafe"));
}

#[test]
fn private_array_keeps_borrowed_prefix_in_logical_order() {
    let rust = run(r#"
use std::slot::{Slot, self};
struct Shelf<T> { bins: [Slot<T>; 6] }
impl<T> Shelf<T> {
    fn blank() -> Self { Self { bins: slot::empty_array() } }
    fn store(&mut self, i: usize, item: T) { self.bins[i].put(item); }
    fn remove(&mut self, i: usize) -> T { self.bins[i].take() }
    fn read(&self, n: usize) -> &[T] { slot::values(&self.bins[..n]) }
}
fn main() {
    let mut s = Shelf::blank();
    s.store(3, String::from("late"));
    s.store(1, String::from("middle"));
    assert!(s.read(0).is_empty());
    assert!(std::panic::catch_unwind(|| s.read(2)).is_err());
    s.store(0, String::from("start"));
    s.store(2, String::from("third"));
    assert_eq!(s.read(4), ["start","middle","third","late"]);
    assert!(std::panic::catch_unwind(|| s.read(7)).is_err());
    assert_eq!(s.remove(1),"middle");
    assert_eq!(s.read(1),["start"]);
    s.store(1, String::from("again"));
    assert_eq!(s.read(3), ["start","again","third"]);
}
"#);
    assert!(rust.contains("Packed"));
    assert!(!rust.contains("unsafe"));
}

#[test]
fn preserves_custom_modules_and_rejects_unrepresentable_views() {
    let custom = "mod std { pub mod slot { pub struct Slots(pub usize); } }
        use std::slot::Slots; fn main() { assert_eq!(Slots(7).0,7); }";
    assert_eq!(run(custom).trim(), custom);
    for source in [
        "use std::slot::{self, Slot}; fn view<T>(s: &[Slot<T>])->&[T] { slot::values(s) }",
        "use std::slot::{self, Slots as Slot}; struct Data { a: [Slot<u8>; 2] }
         impl Data { fn get(&self) -> &[u8] { slot::values(&self.a[..1]) } }",
        "use std::slot::*; fn block() -> Slots<u8> { Slots::new() }",
        "use std::slot::Slots; fn bad() { let mut s = Slots::new(); let _: u32 = s.at(0); }",
        "use std::slot::Slots; fn __rr_slot() {}",
        "#![dialect(Rust)] use std::slot::Slots;",
    ] {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/lib.rt"), source).unwrap();
        assert!(
            crate_target::to_rust(dir.path(), "slot_demo", None).is_err(),
            "{source}"
        );
    }
}
