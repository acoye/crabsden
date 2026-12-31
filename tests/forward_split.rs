use crabsden::{checks, forward, project, to_rattle, to_rust};
use std::fs;

#[test]
fn split_bindings_are_resolved_before_shadowing() {
    let source = r#"
use std::io::{BufRead, Read};
fn count(text:&str) -> Option<usize> {
    let (text, other) = text.trim().split_once('=').unwrap_or(("default", text));
    let (prefix, rest) = other.rsplit_once('/')?;
    Some(text.bytes().count() + prefix.lines().count() + rest.split(',').count())
}"#;
    let package = to_rattle(source, "labels", Some("count"), true, None).unwrap();
    let text = package.file("src/lib.rt").unwrap();
    assert!(!text.contains("std::io"));
    assert!(text.contains("unwrap_or"));
    checks::compile(to_rust(text, "labels").unwrap()).unwrap();
}

#[test]
fn opaque_receivers_fallbacks_and_rebindings_keep_ambiguity_checks() {
    for body in [
        "let (a,b) = source.split_once('=').unwrap_or((text, text));",
        "let (a,b) = text.split_once('=').unwrap_or((text, source));",
        "let (a,b) = text.split_once('=').unwrap_or((text, text)); let b = source;",
        "let (a,ref b) = text.split_once('=').unwrap_or((text, text));",
        "let b = source; { let (a,b) = text.split_once('=').unwrap_or((text, text)); }",
    ] {
        let src =
            format!("use std::io::Read; fn check<T>(source:T, text:&str) {{ {body} b.bytes(); }}");
        assert_eq!(
            forward::lower(&src, Some("check"), false).unwrap_err().code,
            "ambiguous-method",
            "{src}"
        );
    }
    let shadowed = "use std::io::Read; fn run<str>(input:&str) { let (l,r) = input.split_once('.').unwrap_or((input,input)); l.bytes(); }";
    assert_eq!(
        forward::lower(shadowed, Some("run"), false)
            .unwrap_err()
            .code,
        "ambiguous-method"
    );
}

#[test]
fn string_pair_in_a_trait_impl_does_not_call_a_private_namesake() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib.rs");
    let source = r#"
mod other {
    pub struct Buffer;
    impl Buffer { fn bytes(&self) -> u8 { 0 } }
}
mod labels {
    use std::str::FromStr;
    use std::io::Read;
    pub struct Size(usize);
    impl FromStr for Size {
        type Err = ();
        fn from_str(text:&str) -> Result<Self,Self::Err> {
            let (left,right) = text.split_once('|').unwrap_or((text, "empty"));
            Ok(Self(left.bytes().count() + right.bytes().count()))
        }
    }
    pub fn run(_:crate::other::Buffer, line:&str) -> bool { Size::from_str(line).is_ok() }
}"#;
    fs::write(&root, source).unwrap();
    let convert = || project::convert(&root, "labels", Some("labels::run"), false, None);
    let package = convert().unwrap();
    let text = package.file("src/lib.rt").unwrap();
    assert!(!text.contains("fn bytes"));
    assert!(!text.contains("Read"));
    assert!(text.contains("Self("));
    checks::compile(to_rust(text, "labels").unwrap()).unwrap();

    // A real reference to the private method must still fail before flattening.
    fs::write(
        &root,
        source
            .replace("_:crate::other::Buffer", "buf:crate::other::Buffer")
            .replace(
                "{ Size::from_str(line)",
                "{ buf.bytes(); Size::from_str(line)",
            ),
    )
    .unwrap();
    assert_eq!(convert().unwrap_err().code, "module-visibility");
}

#[test]
fn self_constructor_is_local_to_tuple_and_unit_impls() {
    let source = r#"
struct Pair<T>(T, T);
impl<T> Pair<T> { fn new(a:T, b:T) -> Self { Self(a,b) } }
struct Flag;
impl Flag { fn new() -> Self { Self } }
fn run() { let _ = Pair::new(1,2); let _ = Flag::new(); }
"#;
    let package = to_rattle(source, "pairs", Some("run"), false, None).unwrap();
    checks::compile(to_rust(package.file("src/lib.rt").unwrap(), "pairs").unwrap()).unwrap();
    for src in [
        "fn f() { let _ = Self(1); }",
        "struct S { a:u8 } impl S { fn f() -> Self { Self(1) } }",
        "enum E { V } impl E { fn f() -> Self { Self } }",
        "trait T { fn f() -> Self { Self(1) } }",
        "struct S(u8); impl S { fn f() { fn g() { Self(1); } } }",
    ] {
        assert!(forward::lower(src, None, false).is_err(), "{src}");
    }
}

#[test]
fn self_cannot_bypass_restricted_tuple_fields_across_modules() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib.rs");
    let src = r#"
mod value { pub struct Meter(pub u8, u8); }
mod creator {
    use crate::value::Meter as Unit;
    impl Unit { fn new() -> Self { Self(1,2) } }
    fn run() -> Unit { Unit::new() }
}
"#;
    fs::write(&root, src).unwrap();
    let convert = || project::convert(&root, "values", Some("creator::run"), false, None);
    assert_eq!(convert().unwrap_err().code, "module-visibility");
    fs::write(&root, src.replace(", u8);", ", pub(crate) u8);")).unwrap();
    let package = convert().unwrap();
    checks::compile(to_rust(package.file("src/lib.rt").unwrap(), "values").unwrap()).unwrap();
}
