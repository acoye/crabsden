use crabsden::crate_target;
use std::{fs, process::Command};

#[test]
fn zeroed_fields_are_isolated_and_access_stays_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.rt");
    let source = r#"
use std::sync::atomic::{AtomicI16, Ordering};
#[derive(Drop)]
struct Data { flag: bool, delta: i32, pos: AtomicI16 }
#[thread_local]
static ROW: Data;
fn bump(item: &Data) -> i16 {
    if item.flag || item.delta != 0 { return -1; }
    item.pos.fetch_add(4, Ordering::SeqCst)
}
fn step() -> i16 ensures { result ≥ 0 } { bump(unsafe { &ROW }) }
fn main() {
    assert_eq!(step(),0);
    let result = std::thread::join(step,step);
    assert_eq!(result,(0,4));
}
"#;
    fs::write(&input, source).unwrap();
    let package = crate_target::to_rust(&input, "tab", None).unwrap();
    let rust = package.file("src/main.rs").unwrap();
    assert!(rust.contains(".with(bump)"));
    assert!(!rust.contains("unsafe") && !rust.contains("__rr_tls"));
    let out = dir.path().join("out");
    package.publish(&out).unwrap();
    crate_target::to_rattle_workspace(&out, &out, None, false, false).unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(out)
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn scalar_access_is_exact_and_other_unsafe_code_stays_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    let source = "#[thread_local] static N: u16; fn read(it: &u16)->u16 { *it } fn fetch()->u16 { read(unsafe { &N }) }";
    fs::write(&input, source).unwrap();
    crate_target::to_rust(&input, "number", None).unwrap();
    for bad in [
        source.replace("&N", "&mut N"),
        source.replace("&N", "side(); &N"),
        source.replace("read(unsafe { &N })","unsafe { read(&N) }"),
        source.replace("fetch()", "fetch(N:u16)"),
        source.replace("static N", "static mut N"),
        source.replace("static N", "pub static N"),
        source.replace("u16", "String"),
        source.replace("it: &u16", "it: &'static u16"),
        format!("use alt::*; {source}"),
        format!("type u16 = i32; {source}"),
        format!("mod std {{}} {source}"),
        format!("{source} fn extra() {{ unsafe {{}} }}"),
        format!("{source} fn leak()-> &'static u16 {{ unsafe {{ &N }} }}"),
        format!("{source} struct __rr_plain_local;"),
        "struct D { value: u8 } impl Drop for D { fn drop(&mut self){} } #[thread_local] static N: D; fn read(it: &D)->u8 { it.value } fn fetch()->u8 { read(unsafe { &N }) }".into(),
    ] {
        fs::write(&input,&bad).unwrap();
        assert!(crate_target::to_rust(&input,"negative",None).is_err(),"{bad}");
    }
}
