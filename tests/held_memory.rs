use crabsden::{Result, crate_target, package::Package};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"
//! Single allocation with an explicit release.
#![total]
use std::ptr::NonNull;
use std::marker::Owns;
use std::alloc::{allocate_one, deallocate_one};

pub struct Receipt(NonNull<i16>);
unsafe impl Owns for Receipt {
    ghost Value = { ℤ };
    ghost decode = { λ _ it. specs.read it };
    ghost definition = { specs.inventory };
}
unsafe impl Send for Receipt {}
impl Receipt {
    pub fn reserve(n: i16) -> Receipt
        ensures { result ≡ n }
    {
        let target = allocate_one();
        unsafe { *target.as_ptr() = n };
        Receipt(target)
    }
    pub fn redeem(self) -> i16
        ensures { result ≡ self }
    {
        let Receipt(raw) = self;
        unsafe {
            let number = *raw.as_ptr();
            deallocate_one(raw);
            number
        }
    }
}
"#;

fn translate(text: &str) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    fs::write(&input, text).unwrap();
    crate_target::to_rust(&input, "ledger", None)
}

fn compile(dir: &Path, body: &str) -> std::process::Output {
    fs::write(
        dir.join("client.rs"),
        format!(
            "#[path=\"out/src/lib.rs\"] mod ledger; use ledger::Receipt; fn main() {{ {body} }}"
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
fn transfer_and_consumption_preserve_the_integer_and_drop_contract() {
    let pkg = translate(SOURCE).unwrap();
    let rust = pkg.file("src/lib.rs").unwrap();
    assert!(rust.contains("ManuallyDrop<Box<Cell<T>>>"));
    assert!(rust.contains("#[must_use]"));
    assert!(!rust.contains("unsafe") && !rust.contains("NonNull"));
    let target = pkg.report().crate_target.as_ref().unwrap();
    let file = &target.files[&target.root];
    assert_eq!(file.memory_edits.len(), 6);
    for operation in ["owned-allocation", "owned-release"] {
        let e = file
            .memory_edits
            .iter()
            .find(|e| e.operation == operation)
            .unwrap();
        assert!(SOURCE[e.range.clone()].contains("unsafe"));
    }
    for (kind, keyword, count) in [("ghost-member", "ghost", 3), ("ensures", "ensures", 2)] {
        let edits: Vec<_> = file.erasures.iter().filter(|e| e.kind == kind).collect();
        assert_eq!(edits.len(), count);
        for e in edits {
            assert!(SOURCE[e.start..e.end].starts_with(keyword));
            assert!(
                file.memory_edits
                    .iter()
                    .all(|m| m.range.end <= e.start || m.range.start >= e.end)
            );
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let out = path.join("out");
    pkg.publish(&out).unwrap();
    crate_target::to_rattle_workspace(&out, &out, None, false, false).unwrap();
    let build = compile(
        path,
        r#"
        assert!(!std::mem::needs_drop::<Receipt>());
        for n in [i16::MIN,-3,0,i16::MAX] {
            let ticket = Receipt::reserve(n);
            let redeemed = std::thread::spawn(move || ticket.redeem()).join().unwrap();
            assert_eq!(redeemed,n);
        }
    "#,
    );
    assert!(build.status.success(), "{build:?}");
    assert!(
        Command::new(path.join("client"))
            .status()
            .unwrap()
            .success()
    );
    for (body, expected) in [
        (
            "let t = Receipt::reserve(1); t.redeem(); t.redeem();",
            "E0382",
        ),
        (
            "fn needs_sync<T: Sync>() {} needs_sync::<Receipt>();",
            "E0277",
        ),
        (
            "fn needs_copy<T: Copy>() {} needs_copy::<Receipt>();",
            "E0277",
        ),
        ("let _ = Receipt::reserve(1).0;", "E0616"),
        (
            "let t = Receipt::reserve(1); let b = &t; t.redeem(); let _ = &b;",
            "E0505",
        ),
    ] {
        let err = compile(path, body);
        assert!(
            !err.status.success() && String::from_utf8_lossy(&err.stderr).contains(expected),
            "{err:?}"
        );
    }
}

#[test]
fn only_closed_single_owner_storage_is_adapted() {
    for changed in [
        SOURCE.replace("unsafe impl Send for Receipt {}", ""),
        SOURCE.replace("Send for Receipt", "Sync for Receipt"),
        SOURCE.replace("std::ptr", "other::ptr"),
        SOURCE.replace("NonNull<i16>", "pub NonNull<i16>"),
        SOURCE.replace("Receipt", "Heap"),
        SOURCE.replace(
            "let target = allocate_one()",
            "let target = allocate_one::<i16>()",
        ),
        SOURCE.replace(" = n };", " = 12 };"),
        SOURCE.replace("let number =", "let raw ="),
        SOURCE.replace("deallocate_one(raw);", ""),
        SOURCE.replace(
            "deallocate_one(raw);",
            "deallocate_one(raw); deallocate_one(raw);",
        ),
        SOURCE.replace("*raw.as_ptr()", "*raw.as_ptr().add(1)"),
        SOURCE.replace("fn redeem(self)", "fn redeem(&self)"),
        SOURCE.replace("ghost Value = { ℤ };", "X!();"),
        SOURCE.replace("ghost decode", "ghost definition"),
        SOURCE.replace("ensures { result ≡ n }", "ghost target: { ℤ }"),
        format!("{SOURCE}\nimpl Drop for Receipt {{ fn drop(&mut self) {{}} }}"),
        format!("{SOURCE}\nfn expose(x: Receipt) -> NonNull<i16> {{ x.0 }}"),
    ] {
        assert!(translate(&changed).is_err(), "{changed}");
    }
}
