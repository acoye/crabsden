use crabsden::{Result, crate_target, package::Package};
use std::{fs, process::Command};

const SOURCE: &str = r#"
use std::collections::{BTreeSet, BTreeMap};
use std::alloc::Global;

fn insert_once(table: &mut BTreeMap<String, String>, k: String, v: String, n: &mut usize)
    -> Result<Option<String>, (String, String)>
    ensures { length result ≤ 1 }
{
    table.try_put({ *n += 1; k }, { *n *= 2; v })
}
fn mark(keys: &mut BTreeSet<Box<u16>>, key: Box<u16>) -> Result<bool, Box<u16>> {
    keys.try_put(key)
}
fn offer(items: &mut Vec<u16>, value: u16) -> Result<(), u16> {
    items.try_push(value)
}
fn transport(s: String, seen: &mut usize) -> String {
    match Box::try_new_in({ *seen += 1; s }, Global) {
        Ok(payload) => *payload,
        Err(original) => { *seen += 10; original }
    }
}
"#;

fn translate(text: &str) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    fs::write(&input, text).unwrap();
    crate_target::to_rust(&input, "fallible_ops", None)
}

fn run(source: &str, refused: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let body = r#"
fn main() {
    let mut counter = 0;
    let input = String::from("moved");
    let ptr = input.as_ptr();
    let output = transport(input, &mut counter);
    assert_eq!(output.as_ptr(),ptr);
    assert_eq!(counter, if REFUSED { 11 } else { 1 });

    let mut list=Vec::new();
    assert_eq!(offer(&mut list, 53), Ok(()));
    assert_eq!(list, [53]);

    let mut table = BTreeMap::new();
    let mut n = 0;
    assert_eq!(insert_once(&mut table,"z".into(),"first".into(), &mut n), Ok(None));
    assert_eq!(n,2);
    assert_eq!(insert_once(&mut table,"z".into(),"next".into(), &mut n), Ok(Some("first".into())));
    assert_eq!(n,6);
    let value = String::from("other");
    let before = value.as_ptr();
    let result = insert_once(&mut table,"a".into(),value, &mut n);
    assert_eq!(n,14);
    assert_eq!(table.get("z").unwrap(), "next");
    if REFUSED {
        let (key,back) = result.unwrap_err();
        assert_eq!(key,"a");
        assert_eq!(back.as_ptr(),before);
        assert!(table.get("a").is_none());
    } else {
        assert_eq!(result,Ok(None));
        assert_eq!(table.get("a").unwrap().as_ptr(),before);
    }

    let mut keys=BTreeSet::new();
    assert_eq!(mark(&mut keys,Box::new(9)),Ok(true));
    assert_eq!(mark(&mut keys,Box::new(9)),Ok(false));
    let added=Box::new(12);
    let address=&*added as *const u16;
    let result = mark(&mut keys,added);
    assert!(keys.contains(&9));
    assert_eq!(keys.contains(&12), !REFUSED);
    if REFUSED {assert!(std::ptr::eq(&*result.unwrap_err(),address));}
}
"#;
    fs::write(
        path.join("program.rs"),
        format!("{source}\nconst REFUSED:bool={refused};\n{body}"),
    )
    .unwrap();
    let build = Command::new("rustc")
        .current_dir(path)
        .args([
            "--edition=2024",
            "--forbid=unsafe_code",
            "program.rs",
            "-o",
            "program",
        ])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    assert!(
        Command::new(path.join("program"))
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn moves_inputs_once_and_returns_ownership_if_storage_is_refused() {
    let pkg = translate(SOURCE).unwrap();
    let rust = pkg.file("src/lib.rs").unwrap();
    assert!(!rust.contains("Box::new") && !rust.contains("unsafe"));
    let target = pkg.report().crate_target.as_ref().unwrap();
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("failure thresholds"))
    );
    assert_eq!(target.files[&target.root].collection_adaptations, Some(4));
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    pkg.publish(&out).unwrap();
    crate_target::to_rattle_workspace(&out, &out, None, false, false).unwrap();
    run(rust, false);
    // Force capacity overflow instead of attempting to exhaust the host.
    // The first key still fits. Updating it must not request more memory.
    let refused = rust
        .replace(
            "slot.try_reserve_exact(1)",
            "slot.try_reserve_exact(usize::MAX)",
        )
        .replace(
            "self.0.try_reserve(1)",
            "self.0.try_reserve(if self.0.is_empty() { 1 } else { usize::MAX })",
        );
    run(&refused, true);
}

#[test]
fn refuses_escaping_representations_and_unresolved_operations() {
    for changed in [
        SOURCE.replace("fn mark", "pub fn mark"),
        SOURCE.replace("std::collections", "other::collections"),
        SOURCE.replace("Global)", "other())"),
        SOURCE.replace("Ok(payload) => *payload", "Ok(payload) => *payload.clone()"),
        SOURCE.replace("Ok(payload) =>", "Ok(payload) if true =>"),
        SOURCE.replace("insert_once", "__rr_single"),
        SOURCE.replace("seen: &mut usize", "Global: &mut usize"),
        format!("{SOURCE}\nfn layout() -> usize {{ std::mem::size_of::<BTreeMap<u8,u8>>() }}"),
        format!(
            "{SOURCE}\nfn leak(s:String) -> Result<Box<String>,String> {{ Box::try_new_in(s,Global) }}"
        ),
        format!("{SOURCE}\nfn unrelated() {{ use other::Box; }}"),
        format!("{SOURCE}\nstruct Box;"),
    ] {
        assert!(translate(&changed).is_err(), "{changed}");
    }
}
