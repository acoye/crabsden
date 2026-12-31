use crabsden::{checks, forward, project, to_rattle, to_rust};

fn compile(source: &str, total: bool) -> Vec<String> {
    let package = to_rattle(source, "methods", Some("run"), total, None).unwrap();
    let text = package.file("src/lib.rt").unwrap();
    checks::compile(to_rust(text, "methods").unwrap()).unwrap();
    package.report().obligations.clone()
}

#[test]
fn option_and_unsigned_fields_follow_declarations_not_call_site_names() {
    let notes = compile(
        r#"
use core::option::Option as Maybe;
type Slot<T> = Maybe<T>;
struct Window { offset: u32, start: Slot<u32> }
impl Window {
    fn check(&mut self, step: u32) -> bool {
        let start = self.start.get_or_insert(self.offset);
        start.is_power_of_two() && self.offset.is_multiple_of(step)
    }
}
fn run(w: &mut Window, [step, end]: [u32; 2]) -> bool {
    w.check(step) && end.is_multiple_of(0)
}
"#,
        true,
    );
    assert!(notes.iter().any(|note| note.contains("unused argument")));
    compile(
        r#"
fn run(item: &mut Option<u64>, number: usize) -> bool {
    let item = item.get_or_insert(7);
    *item == 7 && (number as u16).is_multiple_of(3) && 0u128.is_multiple_of(0)
}
"#,
        false,
    );
}

#[test]
fn split_checks_cover_text_boundaries_and_slice_fields() {
    compile(
        r#"
struct Packet<'a>(&'a [u8]);
impl<'a> Packet<'a> {
    fn prefix(&self, n: usize) -> Option<&'a [u8]> {
        let (head, _) = self.0.split_at_checked(n)?;
        Some(head)
    }
}
fn run(packet: Packet<'_>, text: &str, n: usize) -> bool {
    text.split_at_checked(n).is_some() && packet.prefix(n).is_some()
}
"#,
        true,
    );
    compile(
        r#"
fn run<const N: usize>(data: &[usize; N], at: usize) -> bool {
    data.split_at_checked(at).is_some() && "é".split_at_checked(at).is_none()
}
"#,
        false,
    );
}

#[test]
fn formatter_is_inherent_and_does_not_need_the_write_trait() {
    let source = r#"
use std::fmt as pretty;
struct Token;
impl pretty::Display for Token {
    fn fmt(&self, dst: &mut pretty::Formatter<'_>) -> pretty::Result {
        dst.write_str("ready")
    }
}
fn run() -> String { Token.to_string() }
"#;
    compile(source, false);
    compile(
        r#"
use std::fmt::Formatter as F;
fn run(out:&mut F<'_>) -> std::fmt::Result { out.write_str("status") }
"#,
        true,
    );
    compile(
        r#"
use std::fmt::Write as _;
fn run(mut out: String) -> bool { out.write_str("more").is_ok() }
"#,
        false,
    );
}

#[test]
fn aliases_survive_module_projection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lib.rs");
    std::fs::write(
        &root,
        r#"
mod info {
    pub type Count = u16;
    pub struct Data { pub n: Count, pub memo: Option<Count> }
}
mod logic {
    use crate::info::Data;
    pub fn run(r:&mut Data)->bool {
        let _ = r.memo.get_or_insert(r.n);
        r.n.is_multiple_of(2)
    }
}
"#,
    )
    .unwrap();
    let pkg = project::convert(&root, "methods", Some("logic::run"), false, None).unwrap();
    checks::compile(to_rust(pkg.file("src/lib.rt").unwrap(), "methods").unwrap()).unwrap();
}

#[test]
fn associated_paths_and_variant_inference_have_the_same_checks() {
    let notes = compile(
        r#"
use std::option::Option as Slot;
fn run(x: u8, text: &str) -> bool {
    let mut slot = None;
    let old = *slot.get_or_insert(x);
    let mut other = Some(6u8);
    let value = *Slot::get_or_insert(&mut other, old);
    u8::is_multiple_of(value, x) && <str>::split_at_checked(text, 0).is_some()
}
"#,
        true,
    );
    assert_eq!(
        notes
            .iter()
            .filter(|o| o.contains("unused argument"))
            .count(),
        2
    );
    compile(
        r#"
struct Custom;
impl Custom {
    fn is_multiple_of(&self, n: bool) -> bool { n }
}
fn run(value: Custom) -> bool { value.is_multiple_of(false) }
"#,
        true,
    );
}

#[test]
fn same_named_receivers_arguments_and_local_traits_do_not_grant_dispatch() {
    for source in [
        "fn run(x: i32) { x.is_multiple_of(3); }",
        "fn run(x:i16) { i16::is_multiple_of(x, 2); }",
        "fn run(x:i32) { <core::primitive::i32>::is_multiple_of(x, 2); }",
        "fn run(x:u32) { u32::is_multiple_of(x); }",
        "fn run(x:&mut Option<u8>) { Option::split_at_checked(x,2); }",
        "struct Other; fn Some(_:u32)->Other{Other} fn run(){ let mut x=Some(2); x.get_or_insert(1); }",
        "fn run<u32>(n: u32) { n.is_multiple_of(3); }",
        "struct Option; fn run(x: Option) { x.get_or_insert(3); }",
        "fn run<T>(s: &mut T, x:&mut Option<u8>) { s.get_or_insert(3); }",
        "fn run(x:u32) { let x = true; x.is_multiple_of(3); }",
        "fn run(x:u32) { x.is_multiple_of::<u32>(3); }",
        "fn run(s:&[u32]) { s.split_at_checked(); }",
        "fn run(x:&mut Option<u8>) { x.split_at_checked(2); }",
        "fn run(x:&mut String) { x.write_str(\"\"); }",
        "struct Formatter; fn run(x:&mut Formatter) { x.write_str(\"\"); }",
        "struct S<T>{ arg:T } fn run(s:S<i16>) { s.arg.is_multiple_of(2); }",
        "trait Ext { fn get_or_insert(&self, n:u8); } fn run(mut o:Option<u8>){ o.get_or_insert(4); }",
        "fn run(n:u32){ trait Ext { fn is_multiple_of(&self, n:u32); } n.is_multiple_of(2); }",
    ] {
        for total in [false, true] {
            assert!(
                forward::lower(source, Some("run"), total).is_err(),
                "{source}"
            );
        }
    }
}

#[test]
fn panic_and_effect_checks_still_apply_inside_arguments() {
    let source =
        "fn run(d: u32, slot:&mut Option<u32>) { slot.get_or_insert(d.checked_add(1).unwrap()); }";
    let lower = forward::lower(source, Some("run"), true).unwrap();
    assert!(
        lower
            .obligations
            .iter()
            .any(|o| o.contains("panic preconditions"))
    );
    let io = "fn run(b: &mut Option<String>) { b.get_or_insert(std::fs::read_to_string(\"a\").unwrap()); }";
    let safety = forward::lower(io, Some("run"), false).unwrap();
    assert_eq!(
        forward::annotate(&safety, None, true).unwrap_err().code,
        "totality-io"
    );
}
