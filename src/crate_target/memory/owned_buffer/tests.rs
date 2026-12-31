use super::*;
use std::{fs, process::Command};

#[test]
fn rejects_aliases_misindexed_reads_and_extra_operations() {
    let a = Array {
        owner: &parse_quote!(Queue),
        ty: &parse_quote!(E),
        data: &parse_quote!(base),
        cap: &parse_quote!(reserved),
        len: &parse_quote!(count),
        get: &parse_quote!(lookup),
    };
    let get = "pub fn lookup(&self, n:usize)->&E { unsafe { &*self.base.as_ptr().add(n) } }";
    let access = |text: &str| a.access(&syn::parse_str(text).unwrap(), false);
    assert_eq!(access(get).unwrap().1, "{&self.0[n]}");
    for bad in [
        get.replace(".add(n)", ".add(n+1)"),
        get.replace("self.base", "self.other"),
        get.replace("unsafe", "effect(); unsafe"),
        get.replace("&self", "&mut self"),
    ] {
        assert!(access(&bad).is_none());
    }
    assert!(!names(&[&parse_quote!(offset), &parse_quote!(r#offset)]));
    assert!(!names(&[&parse_quote!(__n)]));
    let altered: ImplItemFn = parse_quote!(
        fn drop(&mut self) {
            let Queue {
                base,
                reserved,
                count,
            } = *self;
            let mut j = 0;
            while j != count {
                unsafe { ptr::drop_in_place(base.as_ptr().add(j)) };
                j += 2;
            }
            unsafe { deallocate(base, reserved) };
        }
    );
    assert!(a.release(&altered).is_none());
}

#[test]
fn emitted_storage_preserves_capacity_clone_order_and_panic_cleanup() {
    let append = grow(&parse_quote!(entry));
    let clone = duplicate(&parse_quote!(E));
    let mut source = format!(
        "{STORAGE}
        struct Queue<E>(__M<__V<E>>,__C<usize>);
        impl<E> Queue<E> {{
            fn empty()->Self {EMPTY}
            fn append(&mut self,entry:E) {append}
        }}
        impl<E:Clone> Clone for Queue<E> {{fn clone(&self)->Self {clone}}}
        impl<E> Drop for Queue<E> {{fn drop(&mut self) {RELEASE}}}
    "
    );
    source.push_str(
        r#"
use std::{sync::Mutex,panic::{catch_unwind,AssertUnwindSafe}};
static EVENTS: Mutex<Vec<i32>>=Mutex::new(Vec::new());
fn record(n:i32){ EVENTS.lock().unwrap().push(n); }
fn check(want:&[i32]) {
    assert_eq!(std::mem::take(&mut *EVENTS.lock().unwrap()),want);
}
struct Entry(i32);
impl Clone for Entry {
    fn clone(&self)->Self {
        record(self.0);
        if self.0==11 { panic!("clone"); }
        Self(self.0)
    }
}
impl Drop for Entry {
    fn drop(&mut self){
        record(-self.0);
        if self.0==17 { panic!("drop"); }
    }
}
#[derive(Copy)]
struct Flag(i32);
impl Clone for Flag {
    fn clone(&self)->Self{ record(self.0); *self }
}
fn queue(numbers:&[i32])->Queue<Entry> {
    let mut q=Queue::empty();
    for &n in numbers { q.append(Entry(n)); }
    q
}
fn main(){
    let q=queue(&[1,2,3,4]);
    assert_eq!(q.1.get(),7);
    let mut other=q.clone();
    assert_eq!(other.1.get(),4);
    other.append(Entry(5));
    assert_eq!(other.1.get(),9);
    drop(other);
    std::thread::spawn(move||drop(q)).join().unwrap();
    check(&[1,2,3,4,-1,-2,-3,-4,-5,-1,-2,-3,-4]);
    let mut flags=Queue::empty();
    flags.append(Flag(28));
    flags.append(Flag(29));
    drop(flags.clone());
    check(&[28,29]);
    let original=queue(&[10,11,12]);
    assert!(catch_unwind(AssertUnwindSafe(||original.clone())).is_err());
    check(&[10,11]);
    drop(original);
    check(&[-10,-11,-12]);
    assert!(catch_unwind(||drop(queue(&[16,17,18]))).is_err());
    check(&[-16,-17]);
    let mut z=Queue::empty();
    for _ in 0..16 { z.append(()) }
    assert_eq!(z.1.get(),31);
}
"#,
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let compile = |text: &str| {
        fs::write(path.join("check.rs"), text).unwrap();
        Command::new("rustc")
            .current_dir(path)
            .args([
                "--edition=2024",
                "--forbid=unsafe_code",
                "check.rs",
                "-o",
                "check",
            ])
            .output()
            .unwrap()
    };
    let result = compile(&source);
    assert!(result.status.success(), "{result:?}");
    let out = Command::new(path.join("check")).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    for extra in [
        "fn test<T:Sync>(){} test::<Queue<u8>>();",
        "fn test<T:Send>(){} test::<Queue<std::rc::Rc<u8>>>();",
    ] {
        let fail = compile(&format!("{source}\nfn reject(){{{extra}}}"));
        assert!(
            !fail.status.success() && String::from_utf8_lossy(&fail.stderr).contains("E0277"),
            "{fail:?}"
        );
    }
}
