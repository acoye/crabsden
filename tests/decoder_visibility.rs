use crabsden::{Result, project};
use std::fs;

const SOURCE: &str = r#"
mod tokens {
    pub struct Bag;
    impl Bag { fn take(&mut self, n: u64) -> u64 { n } }
}
mod app {
    use std::io::Read as Stream;
    use flate2::bufread::GzDecoder as Unpack;
    pub fn run(bytes: &[u8], mut bag: crate::tokens::Bag, n: u64) {
        let mut input = Unpack::new(bytes);
        let _part = (&mut input).take(n + 2);
    }
}
"#;

fn select(source: &str) -> Result<String> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        r#"
[package]
name="sample"
edition="2024"
version="0.1.0"
[dependencies]
flate2="1"
"#,
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        r#"version=4
[[package]]
name="sample"
version="0.1.0"
dependencies=["flate2"]
[[package]]
name="flate2"
version="1.1.10"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="6e634e2e0ebac1ee034020da1ca582e17ffe4e0f5e985823721e168928136dcb"
"#,
    )
    .unwrap();
    let pkg = project::convert(root, "sample", Some("crate::app::run"), false, None)?;
    Ok(pkg.file("src/lib.rt").unwrap().to_owned())
}

#[test]
fn borrowed_decoder_calls_do_not_reach_an_unrelated_private_method() {
    for source in [
        SOURCE.to_owned(),
        SOURCE
            .replace(" as Stream", "")
            .replace(" as Unpack", "")
            .replace("Unpack::", "GzDecoder::"),
        SOURCE.replace(" as Stream", " as _"),
        SOURCE.replace("let _part", "{ let input = bag; } let _part"),
    ] {
        let rt = select(&source).unwrap();
        let compact = rt.split_whitespace().collect::<String>();
        assert!(
            compact.contains("::std::io::Read::take((&mutinput),n+2)"),
            "{rt}"
        );
        assert!(!compact.contains("fntake("));
        crabsden::checks::compile(crabsden::to_rust(&rt, "sample").unwrap()).unwrap();
    }
}

#[test]
fn unknown_receivers_and_shadowed_bindings_still_check_privacy() {
    for source in [
        SOURCE.replace("&mut input", "&mut bag"),
        SOURCE.replace("let _part", "let mut input = bag; let _part"),
        SOURCE.replace("let _part", "let (mut input,) = (bag,); let _part"),
        SOURCE.replace("let _part", "let _other = bag.take(1); let _part"),
        SOURCE.replace("n + 2", "bag.take(n)"),
        SOURCE.replace("take(n + 2)", "take::<u64>(n + 2)"),
        SOURCE.replace("take(n + 2)", "take(n, 2)"),
        SOURCE.replace("take(n + 2)", "take()"),
        SOURCE.replace("&mut input", "&input"),
        SOURCE.replace("(&mut input)", "(input)"),
        SOURCE.replace(
            "let _part = (&mut input).take(n + 2);",
            "let _f = |mut input: crate::tokens::Bag| (&mut input).take(n);",
        ),
    ] {
        assert_eq!(
            select(&source).unwrap_err().code,
            "module-visibility",
            "{source}"
        );
    }
}

#[test]
fn only_the_resolved_read_trait_and_decoder_are_eligible() {
    for source in [
        SOURCE.replace("use std::io::Read as Stream;", ""),
        SOURCE.replace("std::io::Read", "std::io::Write"),
        SOURCE.replace("std::io::Read", "third_party::Read"),
        SOURCE.replace("pub fn run", "trait Other { fn take(self, n: u64); } pub fn run"),
        SOURCE.replace("pub fn run", "use third_party::Trait as _; pub fn run"),
        SOURCE.replace("let _part", "trait Other { fn take(self, n: u64); } let _part"),
        SOURCE.replace("let _part", "struct Stream; let _part"),
        SOURCE.replace("let mut input", "struct Unpack; let mut input"),
        SOURCE.replace("use flate2::bufread::GzDecoder as Unpack;", "struct Unpack; impl Unpack { fn new(_: &[u8]) -> crate::tokens::Bag { crate::tokens::Bag } }"),
    ] {
        assert!(select(&source).is_err(), "{source}");
    }
}

#[test]
fn private_inherent_adapters_remain_distinct_from_imported_read_methods() {
    let source = SOURCE
        .replace(
            "fn take(&mut self, n: u64) -> u64 { n }",
            r#"
          fn take(&mut self, n: u64) -> u64 { n }
          fn bytes<const W: u64>(&mut self) -> u64 { self.take(W) }
          pub fn score(&mut self) -> u64 { self.bytes::<2>() + self.take(1) }"#,
        )
        .replace(
            "let _part",
            "let _ = bag.score(); let _ = input.read_to_end(&mut Vec::new()); let _part",
        );
    let rt = select(&source).unwrap();
    let compact = rt.split_whitespace().collect::<String>();
    for expected in [
        "Self::bytes::<2>(self",
        "Self::take(self,W)",
        "Self::take(self,1)",
        "::std::io::Read::take(",
    ] {
        assert!(compact.contains(expected), "{rt}");
    }
    crabsden::checks::compile(crabsden::to_rust(&rt, "sample").unwrap()).unwrap();
    for bad in [
        source.replace("self.take(1)", "self.take(self.bytes::<1>())"),
        source.replace("fn take(&mut self", "fn take(&self"),
        source.replace("fn take(&mut self", "fn take(self: &mut Self"),
        source.replace("fn take(&mut self, n", "fn take(n"),
        source.replace("fn take(&mut self", "fn take(self"),
        source.replace(
            "fn bytes<const W: u64>(&mut self)",
            "fn bytes<const W: u64>(mut self)",
        ),
    ] {
        assert_eq!(select(&bad).unwrap_err().code, "ambiguous-method", "{bad}");
    }
    let private = source.replace("bag.score()", "bag.take(2)");
    assert_eq!(select(&private).unwrap_err().code, "module-visibility");
}
