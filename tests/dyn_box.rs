use crabsden::{Result, crate_target, package::Package};
use std::{collections::BTreeMap, fs, process::Command};

const STORAGE: &str = r#"
#![total]
use std::{
    marker::{PhantomData, Owns},
    object::{Table, self, RefDyn, FromSized, DynDrop},
    ptr::NonNull,
};
use std::alloc::deallocate_bytes;
use std::ops::DerefUnsized;

pub struct ParcelView<Policy> {
    addr: NonNull<u8>,
    methods: NonNull<()>,
    tag: PhantomData<Policy>,
}

impl<Policy: DynDrop> Drop for ParcelView<Policy> {
    fn drop(&mut self)
        total_if { can_finish }
        panics_only_if { failed }
    {
        let ParcelView { addr, methods, .. } = *self;
        unsafe {
            object::drop_hidden::<Policy>(addr, methods);
            deallocate_bytes(
                addr.as_ptr(), object::size_of_hidden(methods), object::align_of_hidden(methods)
            );
        }
    }
}

#[derive(Drop)]
#[dyn_form(ParcelView)]
pub struct Parcel<Element>(Box<Element>);

impl<Element> Parcel<Element> {
    pub fn wrap(item: Element) -> Parcel<Element> { Parcel(Box::new(item)) }
}

fn inspect<Policy>(target: &ParcelView<Policy>) -> RefDyn<'_, Policy> {
    unsafe { RefDyn::from_parts(target.addr, target.methods) }
}

impl<'read, Policy> DerefUnsized<'read> for ParcelView<Policy> {
    type Ref = RefDyn<'read, Policy>;
    fn deref(&'read self) -> RefDyn<'read, Policy> { inspect(self) }
}

fn seal<Element, Policy>(item: Box<Element>, map: Table<Element, Policy>) -> ParcelView<Policy> {
    let addr = unsafe { NonNull::new_unchecked(Box::into_raw_linear(item) as *mut u8) };
    ParcelView { addr, methods: map.into_raw(), tag: PhantomData }
}

impl<Element, Policy> FromSized<Parcel<Element>> for ParcelView<Policy> {
    type Value = Element;
    type Bounds = Policy;
    ghost coerces = { relation };
    fn from_sized(pkg: Parcel<Element>, entry: Table<Element, Policy>) -> ParcelView<Policy> {
        seal(pkg.0, entry)
    }
}

unsafe impl<Policy> Owns for ParcelView<Policy> {
    ghost Value = { carrier };
    ghost decode = { interpret };
    ghost definition = { ownership };
}
"#;

const CLIENT: &str = r#"
use parcels::Parcel as Pack;
use std::cell::Cell;

trait Poll { fn sample(&self) -> u16; }
struct Tick<'r>(&'r Cell<u16>);
impl Poll for Tick<'_> {
    fn sample(&self) -> u16 { self.0.get() }
}
impl Drop for Tick<'_> {
    fn drop(&mut self) { self.0.set(self.0.get() + 10); }
}
fn start(cell: &Cell<u16>) -> Tick<'_> {
    cell.set(cell.get() + 1);
    Tick(cell)
}

fn measure(cell: &Cell<u16>) -> u16 {
    let _ordinary = Pack::wrap(50u16);
    let first:Pack<dyn Poll + Drop + '_> = Pack::wrap(start(cell),);
    let second: Pack<dyn Poll + Drop + '_> = Pack::wrap(start(cell));
    let before = first.sample();
    drop(first);
    before + second.sample()
}

fn main() -> u8 {
    let state = Cell::new(0);
    if measure(&state) == 14 && state.get() == 22 { 0 } else { 1 }
}
"#;

fn translate(storage: &str, client: &str) -> Result<Package> {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let dep = dir.join("parcels");
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::write(dep.join("src/lib.rt"), storage).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(dir.join("src/main.rt"), client).unwrap();
    crate_target::with_dependencies(
        dir,
        "reading",
        None,
        &BTreeMap::from([("parcels".into(), dep)]),
    )
}

#[test]
fn dynamic_parcels_borrow_dispatch_and_release_once() {
    let pkg = translate(STORAGE, CLIENT).unwrap();
    let target = pkg.report().crate_target.as_ref().unwrap();
    let file = &target.dependencies["parcels"].files["src/lib.rt"];
    let rust = pkg.file(&file.output).unwrap();
    assert!(rust.contains("pub struct Parcel<Element>(Box<Element>)"));
    assert!(rust.contains("pub struct ParcelView<Policy: ?Sized>(Box<Policy>)"));
    assert!(!rust.contains("unsafe"));
    assert!(!rust.contains("NonNull"));
    assert_eq!(
        file.erasures
            .iter()
            .filter(|e| e.kind == "ghost-member")
            .count(),
        4
    );
    assert!(
        file.erasures
            .iter()
            .any(|e| STORAGE[e.start..e.end].contains("total_if { can_finish }"))
    );
    assert!(
        file.memory_edits
            .iter()
            .any(|e| e.operation == "dyn-box-release"
                && STORAGE[e.range.clone()].contains("deallocate_bytes"))
    );
    assert_eq!(target.files["src/main.rt"].dyn_box_adaptations, Some(2));
    let app = pkg.file("src/main.rs").unwrap();
    assert_eq!(app.matches("::parcels::ParcelView::__rr_boxed").count(), 2);
    assert!(app.contains("Pack::wrap(50u16)"));
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("app");
    pkg.publish(&out).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(out)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", tmp.path().join("target"))
        .args(["run", "--locked", "--offline", "--quiet"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn no_raw_operation_or_extra_behavior_escapes_the_protocol() {
    for bad in [
        STORAGE.replace("std::alloc", "vendor::alloc"),
        STORAGE.replace("dyn_form(ParcelView)", "dyn_form(Other)"),
        STORAGE.replace("ghost coerces = { relation };", "X!();"),
        STORAGE.replace("ghost definition", "ghost decode"),
        STORAGE.replace("total_if", "ghost addr: { Addr } total_if"),
        STORAGE.replace("addr: NonNull", "pub addr: NonNull"),
        STORAGE.replace("into_raw_linear(item)", "into_raw(item)"),
        STORAGE.replace("target.addr, target.methods", "target.methods, target.addr"),
        STORAGE.replace("item))", "item.clone()))"),
        STORAGE.replace("seal(pkg.0", "seal(other.0"),
        STORAGE.replace("drop_hidden::<Policy>", "drop_hidden::<Other>"),
        STORAGE.replace("align_of_hidden", "size_of_hidden"),
        STORAGE.replace("deallocate_bytes(", "observe(); deallocate_bytes("),
        format!("{STORAGE} unsafe fn bypass() {{}}"),
        format!("#![dialect(Rust)]\n{STORAGE}"),
    ] {
        let err = translate(&bad, CLIENT).unwrap_err();
        assert_eq!(
            err.code,
            if bad.contains("ghost addr:") {
                "ghost-runtime-use"
            } else {
                "unsafe-runtime"
            },
            "{err:?}"
        );
    }
}

#[test]
fn no_coercion_for_shadowed_types_and_rust_checks_lifetimes() {
    let local = format!(
        r#"
        mod parcels {{
            pub struct Parcel<T>(T);
            impl<T> Parcel<T> {{ pub fn wrap(item: T) -> Self {{ Self(item) }} }}
        }}
        {CLIENT}
    "#
    );
    assert_eq!(
        translate(STORAGE, &local).unwrap_err().code,
        "crate-dependency"
    );
    let reserved = format!("{CLIENT} fn __rr_boxed() {{}}");
    assert_eq!(translate(STORAGE, &reserved).unwrap_err().code, "dyn-box");
    let wrong = CLIENT.replace(" + '_", " + 'static");
    let err = translate(STORAGE, &wrong).unwrap_err();
    assert_eq!(err.code, "rustc");
    assert!(err.message.contains("lifetime"), "{err:?}");
    let hidden = CLIENT
        .replace("let _ordinary = Pack::wrap(50u16);", "")
        .replace("let first:", "type Pack<T> = Option<T>; let first:");
    let err = translate(STORAGE, &hidden).unwrap_err();
    assert_eq!(err.code, "rustc");
    assert!(err.message.contains("E0277"), "{err:?}");
}
