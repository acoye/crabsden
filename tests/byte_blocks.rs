use crabsden::{Result, crate_target, package::Package};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"
use std::alloc;
use std::ptr::NonNull;

pub trait Storage<level u> logic u {
    ghost budget: { Nat };
    fn claim(&self, n: usize) -> Option<NonNull<u8>> requires { n ≤ 99 };
    unsafe fn retire(&self, p: NonNull<u8>, n: usize) requires* { valid p n };
}
pub struct Pool;
impl Storage for Pool {
    ghost budget = { 7 };
    fn claim(&self, bytes: usize) -> Option<NonNull<u8>> { Some(alloc::allocate(bytes)) }
    unsafe fn retire(&self, key: NonNull<u8>, len: usize) {
        unsafe { alloc::deallocate(key, len) }
    }
}
impl<S: Storage> Storage for &S {
    ghost budget = { 3 };
    fn claim(&self, k: usize) -> Option<NonNull<u8>> { S::claim(*self, k) }
    unsafe fn retire(&self, block: NonNull<u8>, k: usize) {
        unsafe { S::retire(*self, block, k) }
    }
}

pub fn check<T: Storage>(s: &T, n: usize) -> bool {
    let candidate = s.claim(n);
    let Some(token) = candidate else { return false; };
    unsafe { s.retire(token, n) };
    true
}

pub fn query<level v>(d: &dyn Storage<v>, count: usize) -> bool logic v {
    let slot = d.claim(count);
    let Some(ticket) = slot else { return false; };
    unsafe { d.retire(ticket, count) };
    true
}

pub fn inspect(n: usize) -> bool { let p = Pool; query(&p, n) }
"#;

fn translate(text: &str) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    fs::write(&input, text).unwrap();
    crate_target::to_rust(&input, "storage", None)
}

fn compile(dir: &Path, body: &str) -> std::process::Output {
    fs::write(
        dir.join("client.rs"),
        format!("#[path=\"out/src/lib.rs\"] mod storage; use storage::*; fn main() {{ {body} }}"),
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
fn reservations_are_borrowed_once_and_released_only_on_success() {
    let package = translate(SOURCE).unwrap();
    let rust = package.file("src/lib.rs").unwrap();
    assert!(!rust.contains("unsafe") && !rust.contains("NonNull"));
    assert!(rust.contains("try_reserve_exact(count).is_err()"));
    assert!(rust.contains("::std::process::abort()"));
    let target = package.report().crate_target.as_ref().unwrap();
    let report = &target.files[&target.root];
    for (kind, expected) in [
        ("level", 2),
        ("logic", 2),
        ("level-argument", 1),
        ("ghost-member", 3),
    ] {
        assert_eq!(
            report.erasures.iter().filter(|e| e.kind == kind).count(),
            expected
        );
    }
    for e in &report.erasures {
        assert!(
            report
                .memory_edits
                .iter()
                .all(|m| m.range.end <= e.start || m.range.start >= e.end)
        );
        if e.kind == "level-argument" {
            assert_eq!(&SOURCE[e.start..e.end], "<v>");
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let out = path.join("out");
    package.publish(&out).unwrap();
    crate_target::to_rattle_workspace(&out, &out, None, false, false).unwrap();
    let build = compile(
        path,
        r#"
        use std::cell::Cell;
        struct Counter(Cell<u32>, Cell<u32>, Pool);
        impl Storage for Counter {
            fn claim(&self,n:usize) -> Option<__Block<'_>> {
                self.0.set(self.0.get()+1);
                if n>8 { None } else { self.2.claim(n) }
            }
            fn retire(&self,b:__Block<'_>,n:usize) {
                self.1.set(self.1.get()+1);
                self.2.retire(b,n)
            }
        }
        let c = Counter(Cell::new(0), Cell::new(0), Pool);
        assert!(check(&&c, 5));
        assert!(!query(&c, 12));
        assert!(query(&c, 8));
        assert!(!check(&c, 9));
        assert_eq!((c.0.get(), c.1.get()), (4,2));
        assert!(inspect(13));
        assert!(inspect(0));
    "#,
    );
    assert!(build.status.success(), "{build:?}");
    assert!(
        Command::new(path.join("client"))
            .status()
            .unwrap()
            .success()
    );
    for (body, code) in [
        (
            "let s=Pool; let b=s.claim(2).unwrap(); s.retire(b,2); s.retire(b,2);",
            "E0382",
        ),
        (
            "let b={let s=Pool; s.claim(2).unwrap()}; Pool.retire(b,2);",
            "E0597",
        ),
        (
            "fn transferable<T:Send>(){} transferable::<__Block>();",
            "E0277",
        ),
        ("let b=Pool.claim(2).unwrap(); let _ = b.0;", "E0616"),
    ] {
        let result = compile(path, body);
        assert!(
            !result.status.success() && String::from_utf8_lossy(&result.stderr).contains(code),
            "{result:?}"
        );
    }
}

#[test]
fn rejects_unrelated_or_ambiguous_operations_and_invalid_levels() {
    for changed in [
        SOURCE.replace("std::alloc", "foreign::alloc"),
        SOURCE.replace("NonNull<u8>", "NonNull<u16>"),
        SOURCE.replace("allocate(bytes)", "allocate(bytes + 1)"),
        SOURCE.replace("deallocate(key, len)", "deallocate(key, other())"),
        SOURCE.replace("S::claim(*self, k)", "None"),
        SOURCE.replace("retire(token, n)", "retire(token, n); s.retire(token, n)"),
        SOURCE.replace("retire(ticket, count)", "retire(ticket, ticket)"),
        SOURCE.replace("s.claim(n)", "s.claim(n + 1)"),
        SOURCE.replace("return false", "return true"),
        SOURCE.replace("query(&p, n)", "query(&p, 1)"),
        SOURCE.replace("Storage<v>", "Storage<unknown>"),
        SOURCE.replace("Storage<v>", "Storage<{ unsafe { side_effect() } }>"),
        SOURCE.replace("level u> logic u", "level NonNull> logic NonNull"),
        SOURCE.replace("ghost budget: { Nat };", "X!();"),
        SOURCE.replace("Pool", "__Block"),
        format!("{SOURCE}\nfn expose(s:&Pool) -> NonNull<u8> {{ s.claim(1).unwrap() }}"),
        format!("{SOURCE}\nfn other() {{ unsafe {{ unrelated() }} }}"),
    ] {
        assert!(translate(&changed).is_err(), "{changed}");
    }
}
