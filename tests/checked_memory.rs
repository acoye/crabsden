use crabsden::crate_target;
use std::{fs, process::Command};

fn verify(source: &str, harness: &str, operations: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    fs::write(&input, source).unwrap();
    let package = crate_target::to_rust(&input, "storage", None).unwrap();
    let report = package.report();
    let target = report.crate_target.as_ref().unwrap();
    let file = &target.files[&target.root];
    for operation in operations {
        assert!(file.memory_edits.iter().any(|e| e.operation == *operation));
    }
    for edit in &file.memory_edits {
        let span = &source[edit.range.clone()];
        assert!(span.contains("unsafe") || span.contains("as_ptr") || span.contains("operations"));
    }
    if source.contains("ensures") {
        assert!(
            file.erasures
                .iter()
                .any(|e| source[e.start..e.end].contains("ensures"))
        );
    }
    assert!(
        report
            .obligations
            .iter()
            .any(|o| o.contains("pointer provenance"))
    );
    let out = dir.path().join("out");
    package.publish(&out).unwrap();
    crate_target::to_rattle_workspace(&out, &out, None, false, false).unwrap();
    let main = dir.path().join("run.rs");
    let bin = dir.path().join("run");
    fs::write(
        &main,
        format!("#[path=\"out/src/lib.rs\"] mod storage;\n{harness}"),
    )
    .unwrap();
    let build = Command::new("rustc")
        .args(["--edition=2024", "--forbid=unsafe_code"])
        .arg(main)
        .arg("-o")
        .arg(&bin)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let result = Command::new(bin).output().unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn reads_and_unique_borrows_are_checked_without_losing_writeback() {
    verify(
        r#"
// 🐚 index offsets include Unicode
ghost { from native.List use set };
pub unsafe fn pick(input:&[i16], at:usize)->i16 requires { at < length input.now } {
    unsafe { *input.as_ptr().add(at) }
}
pub fn sum(input:&[i16])->i32 {
    let base = input.as_ptr();
    let mut total = 0i32;
    for position in 0..input.len() {
        total += unsafe { *base.add(position) } as i32;
    }
    total
}
pub unsafe fn entry<'s,E>(values:&'s mut [E], at:usize)->&'s mut E {
    unsafe { &mut *values.as_mut_ptr().add(at) }
}
pub unsafe fn both<'s,E>(values:&'s mut [E], a:usize,b:usize)->(&'s mut E,&'s mut E) {
    let p=values.as_mut_ptr();
    unsafe {(&mut *p.add(a),&mut *p.add(b))}
}
pub fn fill(slot:&mut u32) ensures { slot.new ≡ 31 } {
    unsafe { *(slot as *mut u32) = 31 }
}
"#,
        r#"
fn main() {
    assert_eq!(storage::pick(&[4,-1],1),-1);
    assert_eq!(storage::sum(&[3,-4,-1]),-2);
    assert_eq!(storage::sum(&[]),0);
    let mut numbers = [5u32,7,9];
    storage::fill(storage::entry(&mut numbers,1));
    let (a,b) = storage::both(&mut numbers,2,0);
    *a=13;
    *b=23;
    assert_eq!(numbers,[23,31,13]);
    assert!(std::panic::catch_unwind(||storage::pick(&[],0)).is_err());
    for (a,b) in [(0,0),(1,3)] {
        assert!(std::panic::catch_unwind(||{storage::both(&mut [3,4],a,b);}).is_err());
    }
}
"#,
        &[
            "slice-read",
            "slice-base",
            "slice-borrow",
            "disjoint-borrow",
            "borrowed-write",
            "checked-signature",
        ],
    );
}

const ROUND_TRIP: &str = r#"
use core::operations::{addr,load,store,with_addr};
pub fn copy(first: i32, second: i32) -> i32 {
    let mut place: i32 = first;
    let base = &raw mut place;
    unsafe {
        let saved = addr(base);
        store(with_addr(base, saved), second);
        load(base)
    }
}
"#;

#[test]
fn unchanged_local_address_becomes_a_mutable_reference() {
    let main = "fn main(){ assert_eq!(storage::copy(8,-55),-55); }";
    for source in [
        ROUND_TRIP.to_string(),
        ROUND_TRIP
            .replace("addr,load,store,with_addr", "load,store")
            .replace("let saved = addr(base);", "")
            .replace("with_addr(base, saved)", "base"),
    ] {
        verify(&source, main, &["operations-import", "local-store-load"]);
    }
}

#[test]
fn inert_raw_span_preserves_the_address_type_without_reading_it() {
    let src = "pub unsafe fn keep_region(p: *mut u8, n: usize)
        requires* { valid p n }
        ensures* { valid p n }
        {}";
    verify(
        src,
        "fn main() {
            let mut numbers = [10, 20, 30];
            let f: fn(*mut u8, usize) = storage::keep_region;
            f(numbers.as_mut_ptr(), numbers.len());
            assert_eq!(numbers, [10, 20, 30]);
        }",
        &["inert-byte-span"],
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lib.rt");
    for bad in [
        src.replace("{}", "{ unsafe { *p = 0 } }"),
        src.replace("{}", "{ check(p); }"),
        src.replace("*mut u8", "*mut String"),
        src.replace("n: usize", "n: usize, extra: usize"),
        src.replace("unsafe fn", "unsafe extern \"C\" fn"),
        format!("type usize = String; {src}"),
        format!("#![dialect(Rust)]\n{src}"),
    ] {
        fs::write(&path, &bad).unwrap();
        let err = crate_target::to_rust(&path, "rejected", None).unwrap_err();
        assert_ne!(err.code, "rustc", "{bad}");
    }
}

const LINEAR: &str = r#"
use std::mem;
pub struct Keeper<A> { pub pool: Vec<A> }
impl<A: Drop> Drop for Keeper<A> {
    fn drop(&mut self) { assert!(self.pool.len() == 1); }
}
impl<A> Keeper<A> {
    pub fn finish(mut self)
        requires { length self.pool ≡ 0 }
    {
        let old = mem::replace(&mut self.pool, Vec::new());
        unsafe { mem::forget_linear(self) };
        old.destroy_empty();
    }
}
"#;

#[test]
fn explicit_release_skips_shell_cleanup_and_leaves_ordinary_drop_alone() {
    verify(
        LINEAR,
        "fn main() {
            let mut owner = storage::Keeper { pool: vec![String::from(\"owned\")] };
            let value = owner.pool.pop().unwrap();
            owner.finish();
            assert_eq!(value, \"owned\");
            drop(storage::Keeper { pool: vec![value] });
        }",
        &["linear-empty-vector"],
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lib.rt");
    for bad in [
        LINEAR.replace("std::mem", "other::mem"),
        LINEAR.replace("old.destroy_empty();", "old.clear();"),
        LINEAR.replace("forget_linear(self)", "forget_linear(old)"),
        LINEAR.replace("unsafe {", "unsafe { log();"),
        LINEAR.replace("pool: Vec<A>", "pool: Vec<A>, id: u8"),
        LINEAR.replace("Vec::new()", "make()"),
        format!("{LINEAR} struct Vec<A>(A);"),
        format!("{LINEAR} unsafe fn side_effect() {{}}"),
    ] {
        fs::write(&path, &bad).unwrap();
        let err = crate_target::to_rust(&path, "rejected", None).unwrap_err();
        assert_ne!(err.code, "rustc", "{bad}");
    }
}

#[test]
fn aliases_unknown_effects_and_other_unsafe_code_are_not_consumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lib.rt");
    let read = "fn f(s:&[u8], i:usize)->u8 { let p=s.as_ptr(); unsafe { *p.add(i) } }";
    for source in [
        read.replace("add(i)", "add(i+1)"),
        read.replace("unsafe", "let p=other(); unsafe"),
        read.replace("unsafe", "consume(p); unsafe"),
        read.replace("unsafe", "let s=other(); unsafe"),
        read.replace("unsafe {", "unsafe { side();"),
        read.replace("unsafe {", "unsafe { prove! { 1 } ;"),
        read.replace("s.as_ptr()", "s.as_ptr().wrapping_add(2)"),
        format!("use crate::other::*; {read}"),
        format!("#![dialect(Rust)] {read}"),
        format!("{read} unsafe fn other(){{}}"),
        format!("{read} unsafe extern \"C\" {{ fn bad(); }}"),
        ROUND_TRIP.replace("base, saved","base, saved+1"),
        ROUND_TRIP.replace("load(base)","load(other)"),
        ROUND_TRIP.replace("core::operations","other::operations"),
        ROUND_TRIP.replace("second);","side());"),
        ROUND_TRIP.replace("saved","store"),
        "fn change(value:&mut u32){unsafe { *(value as *mut u16)=9 }}".into(),
        "fn f<'a,T>(a:&'a mut [T],i:usize,j:usize)->(&'a mut T,&'a mut T){let p=a.as_mut_ptr(); unsafe {(&mut *p.add(i),&mut *p.add(i))}}".into(),
    ] {
        fs::write(&path,&source).unwrap();
        let err=crate_target::to_rust(&path,"negative",None).unwrap_err();
        assert_ne!(err.code,"rustc","{source}: {err}");
    }
}
