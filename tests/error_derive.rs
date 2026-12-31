use crabsden::{batch, project};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("empty")]
    Empty,
    #[error("bad number {0}")]
    Number(u8),
    #[error("problem: {0}")]
    Detail(&'static str),
    #[error("input: {0}")]
    Input(#[from] std::io::Error),
    #[error("nested: {0}")]
    Nested(#[source] std::io::Error),
}
pub fn parse(n: u8) -> Result<u8, Failure> {
    match n {
        0 => Err(Failure::Empty),
        1 => Err(Failure::Detail("invalid")),
        2 => Err(std::io::Error::other("broken").into()),
        3 => Err(Failure::Nested(std::io::Error::other("missing"))),
        4..=12 => Err(Failure::Number(n)),
        _ => Ok(n)
    }
}
"#;
const MANIFEST: &str =
    "[package]\nname='sample'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nthiserror='2'\n";

fn fixture(dir: &Path, manifest: &str, source: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    fs::write(
        dir.join("build.rs"),
        "compile_error!(\"input must never run\");",
    )
    .unwrap();
}

#[test]
fn explicit_error_impls_round_trip_and_preserve_sources() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    fixture(&input, MANIFEST, SOURCE);
    let entry = input.join("src/lib.rs");
    let pkg = project::convert(&entry, "sample", Some("parse"), false, None).unwrap();
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("thiserror 2"))
    );
    let evidence = pkg.report().resolution.as_ref().unwrap();
    assert!(evidence.sources.contains_key(Path::new("Cargo.toml")));
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(!rt.contains("thiserror") && !rt.contains("#[error"));
    let pairs = dir.path().join("pairs");
    let result = batch::require_all(&entry, &pairs, false).unwrap();
    assert_eq!(result.converted, 1);
    let rust = pairs.join("unit_0001/rust");
    // Run only the trusted synthetic projection and these assertions.
    run_projection(
        &rust,
        r#"
fn main() {
    use std::error::Error;
    for n in 0..=u8::MAX {
        let expected = match n {
            0 => "empty".to_string(),
            1 => "problem: invalid".to_string(),
            2 => "input: broken".to_string(),
            3 => "nested: missing".to_string(),
            4..=12 => format!("bad number {n}"),
            _ => { assert_eq!(unit_0001::parse(n).unwrap(), n); continue; }
        };
        let e = unit_0001::parse(n).unwrap_err();
        assert_eq!(e.to_string(), expected);
        match n {
            2 => assert_eq!(e.source().unwrap().to_string(), "broken"),
            3 => assert_eq!(e.source().unwrap().to_string(), "missing"),
            _ => assert!(e.source().is_none()),
        }
    }
}
"#,
    );
}

fn run_projection(rust: &Path, checks: &str) {
    fs::write(rust.join("src/main.rs"), checks).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO"))
        .current_dir(rust)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("build"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const CHAIN: &str = r#"
mod detail {
    #[derive(Debug, thiserror::Error)]
    #[error("blank")]
    pub struct Blank;

    #[derive(Debug)]
    pub enum Phase { Open }

    #[derive(Debug, thiserror::Error)]
    #[error("{stage:?} at {line}: {cause}")]
    pub struct Note {
        pub line: u8,
        pub stage: Phase,
        #[source]
        pub cause: std::io::Error,
        pub tag: u16,
    }

    #[derive(Debug, thiserror::Error)]
    #[error(transparent)]
    pub struct Wrapped(#[from] Note);
}
mod public {
    use super::detail::{Blank, Wrapped as Context, Phase};

    #[derive(Debug, thiserror::Error)]
    pub enum Report {
        #[error(transparent)]
        Forward(#[from] Context),
        #[error("missing {reason}")]
        Empty { #[from] reason: Blank },
        #[error("record {source}")]
        Record { source: Context },
        #[error("step {0:?}")]
        Step(Phase),
    }
}
pub fn parse(n: u8) -> public::Report {
    let wrap = detail::Wrapped::from(detail::Note {
        stage: detail::Phase::Open,
        line: n,
        cause: std::io::Error::other("bad"),
        tag: 4,
    });
    match n {
        0 => detail::Blank.into(),
        1 => public::Report::Record { source: wrap },
        2 => public::Report::Step(detail::Phase::Open),
        _ => wrap.into(),
    }
}
"#;

#[test]
fn nested_transparency_delegates_the_source_and_preserves_distinct_conversions() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    fixture(&input, MANIFEST, CHAIN);
    let pkg = project::convert(&input, "sample", Some("crate::parse"), false, None).unwrap();
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(!rt.contains("thiserror") && !rt.contains("#[error") && !rt.contains("Context"));
    let pairs = dir.path().join("pairs");
    let result = batch::require_all(&input.join("src/lib.rs"), &pairs, false).unwrap();
    assert_eq!(result.converted, 1);
    run_projection(
        &pairs.join("unit_0001/rust"),
        r#"
fn main() {
    use std::error::Error;
    let blank = unit_0001::parse(0);
    assert_eq!(blank.to_string(), "missing blank");
    assert_eq!(blank.source().unwrap().to_string(), "blank");
    assert!(blank.source().unwrap().source().is_none());
    let named = unit_0001::parse(1);
    assert_eq!(named.to_string(), "record Open at 1: bad");
    let context = named.source().unwrap();
    assert_eq!(context.to_string(), "Open at 1: bad");
    assert!(context.source().unwrap().is::<std::io::Error>());
    let stage = unit_0001::parse(2);
    assert_eq!(stage.to_string(), "step Open");
    assert!(stage.source().is_none());
    let forwarded = unit_0001::parse(33);
    assert_eq!(forwarded.to_string(), "Open at 33: bad");
    assert!(forwarded.source().unwrap().is::<std::io::Error>());
}
"#,
    );
}

#[test]
fn rejects_unknown_or_ambiguous_formatting_sources_and_conversions() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        CHAIN.replace("stage:?", "stage"),
        CHAIN.replace("stage:?", "__output:?"),
        CHAIN.replace("stage:?", "stage:?$"),
        CHAIN.replace("{line}", "{line.len()}"),
        CHAIN.replace("#[source]", "#[from]"),
        CHAIN.replace("pub tag: u16", "pub source: std::io::Error"),
        CHAIN.replace("pub tag: u16", "#[backtrace] pub tag: u16"),
        CHAIN.replace(
            "pub cause: std::io::Error",
            "pub cause: Option<std::io::Error>",
        ),
        CHAIN.replace("#[from] Note", "#[source] Note"),
        CHAIN.replace("#[from] Note", "u8"),
        CHAIN.replace("#[from] Note", "Note, u8"),
        CHAIN.replace("#[from] Note", "Phase"),
        CHAIN.replace("source: Context", "#[from] source: super::detail::Wrapped"),
        CHAIN.replace("mod public {", "mod public { const __field_0:u8 = 0;"),
        format!("{CHAIN} impl detail::Blank {{ fn as_display(&self) -> u8 {{ 0 }} }}"),
        format!(
            "{CHAIN} const _: () = {{ impl detail::Note {{ fn as_dyn_error(&self) -> &detail::Blank {{ &detail::Blank }} }} }};"
        ),
    ] {
        fixture(dir.path(), MANIFEST, &source);
        assert_eq!(
            project::convert(dir.path(), "sample", Some("crate::parse"), false, None)
                .unwrap_err()
                .code,
            "unsupported-derive",
            "{source}"
        );
    }
}

#[test]
fn rejects_shadowing_unmodeled_derives_and_ambiguous_messages() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        format!("use elsewhere as thiserror; {SOURCE}"),
        format!("mod thiserror {{}} {SOURCE}"),
        SOURCE.replace("Debug,", "Debug, Clone, vendor::Convert,"),
        SOURCE.replace("Debug,", "Debug, thiserror::Error,"),
        SOURCE.replace("Number(u8)", "Number(#[from] u8)"),
        SOURCE.replace("Number(u8)", "Number(u8,u8)"),
        SOURCE.replace("Number(u8)", "Number { code: u8 }"),
        SOURCE.replace("bad number {0}", "bad number {code}"),
        SOURCE.replace("bad number {0}", "{0:#?}"),
        SOURCE.replace("bad number {0}", "{0}{0}"),
        SOURCE.replace("#[source]", "#[from]"),
        SOURCE.replace("#[source]", "#[cfg(unix)]"),
        SOURCE.replace("error(\"empty\")", "error{\"empty\"}"),
        SOURCE.replace("empty\"", "empty {name}\""),
    ] {
        fixture(dir.path(), MANIFEST, &source);
        assert!(
            project::convert(dir.path(), "sample", Some("crate::parse"), false, None).is_err(),
            "{source}"
        );
    }
    for manifest in [
        MANIFEST.replace("'2'", "'1'"),
        MANIFEST.replace("2024", "2015"),
        MANIFEST.replace("'2'", "{ path='custom' }"),
        format!("{MANIFEST}[patch.crates-io]\nthiserror={{path='custom'}}"),
        format!("{MANIFEST}[target.'cfg(unix)'.dependencies]\nthiserror='1'"),
    ] {
        fixture(dir.path(), &manifest, SOURCE);
        assert!(
            project::convert(dir.path(), "sample", Some("crate::parse"), false, None).is_err(),
            "{manifest}"
        );
    }
}

const PARAMETRIC: &str = r#"
mod failures {
    #[derive(Debug, thiserror::Error)]
    pub enum Issue {
        #[error("bad tag {0}")]
        Tag(u16),
        #[error("document: {0}")]
        Document(#[from] serde_json::Error),
    }
}
use failures::Issue as Trouble;
pub fn validate(input: &str) -> Result<u16, Trouble> {
    let n = input.parse::<u16>().map_err(|_| Trouble::Tag(0))?;
    if n > 99 { return Err(Trouble::Tag(n)); }
    n.checked_sub(1).ok_or(Trouble::Tag(n))
}
"#;

const LOCK: &str = r#"version=4
[[package]]
name="sample"
version="0.1.0"
dependencies=["serde_json","thiserror"]
[[package]]
name="serde_json"
version="1.0.154"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="e7e9cc8b1b85264074fbcc02a88680c4096b1e47df8f739dceb03bf482f04bd6"
[[package]]
name="thiserror"
version="2.0.21"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e"
dependencies=["thiserror-impl"]
[[package]]
name="thiserror-impl"
version="2.0.21"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524"
"#;
#[test]
fn parameterized_error_keeps_real_sources_and_conversions() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    fixture(&input, &format!("{MANIFEST}serde_json='1'\n"), PARAMETRIC);
    fs::write(input.join("Cargo.lock"), LOCK).unwrap();
    let entry = input.join("src/lib.rs");
    let pkg = project::convert(&entry, "sample", Some("validate"), false, None).unwrap();
    let evidence = pkg.report().resolution.as_ref().unwrap();
    let p = evidence.error_parameter.as_ref().unwrap();
    assert_eq!(p.type_path, "crate::failures::Issue");
    assert_eq!(p.variant, "Document");
    assert_eq!(p.argument, "serde_json::Error");
    assert!(evidence.sources.contains_key(Path::new("Cargo.lock")));
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("serde_json::Error"))
    );
    assert_eq!(
        project::convert(&entry, "sample", Some("validate"), true, None)
            .unwrap_err()
            .code,
        "error-contract"
    );
    let pairs = dir.path().join("pairs");
    batch::require_all(&entry, &pairs, false).unwrap();
    run_projection(
        &pairs.join("unit_0001/rust"),
        r#"
fn main() {
    use std::{error::Error, io};
    use unit_0001::{Issue, validate};
    assert_eq!(validate::<io::Error>("5").unwrap(),4);
    assert_eq!(validate::<io::Error>("?").unwrap_err().to_string(),"bad tag 0");
    assert_eq!(validate::<io::Error>("0").unwrap_err().to_string(),"bad tag 0");
    assert_eq!(validate::<io::Error>("104").unwrap_err().to_string(),"bad tag 104");
    let problem: Issue<io::Error> = io::Error::other("broken").into();
    assert_eq!(problem.to_string(), "document: broken");
    assert!(problem.source().unwrap().is::<io::Error>());
    let inner = "oops".parse::<u8>().unwrap_err();
    let other: Issue<std::num::ParseIntError> = inner.into();
    assert!(other.source().unwrap().is::<std::num::ParseIntError>());
}
"#,
    );
}

const SHARED: &str = r#"
mod data {
    #[derive(Debug)]
    pub struct Label(pub &'static str);
    #[derive(Debug, thiserror::Error)]
    #[error("cause: {0}")]
    pub struct Problem(#[from] std::io::Error);
}
mod printing {
    use super::data::Label as Tag;
    use std::fmt::{Display as Print, Formatter, Result};
    impl Print for Tag {
        fn fmt(&self, out: &mut Formatter<'_>) -> Result { out.write_str(self.0) }
    }
}
use data::{Problem, Label};
use std::sync::Arc as Shared;
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("{0}")]
    Named(Label),
    #[error("shared {0}")]
    Shared(#[from] Shared<Problem>),
    #[error(transparent)]
    Pass(Shared<Problem>),
}
pub fn example(n:u8) -> Failure {
    let cause = Shared::new(Problem::from(std::io::Error::other("inner")));
    match n {
        0 => Failure::Named(Label("label")),
        1 => cause.into(),
        _ => Failure::Pass(cause),
    }
}
"#;
#[test]
fn resolves_custom_display_and_preserves_shared_error_identity() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    fixture(&input, MANIFEST, SHARED);
    let entry = input.join("src/lib.rs");
    project::convert(&entry, "sample", Some("example"), false, None).unwrap();
    let pairs = dir.path().join("pairs");
    batch::require_all(&entry, &pairs, false).unwrap();
    run_projection(
        &pairs.join("unit_0001/rust"),
        r#"
fn main() {
    use std::{error::Error, sync::Arc, io};
    use unit_0001::{Problem, example};
    assert_eq!(example(0).to_string(),"label");
    let shared=example(1);
    assert_eq!(shared.to_string(),"shared cause: inner");
    assert!(shared.source().unwrap().is::<Arc<Problem>>());
    assert!(shared.source().unwrap().source().unwrap().is::<io::Error>());
    let pass=example(2);
    assert_eq!(pass.to_string(),"cause: inner");
    assert!(pass.source().unwrap().is::<io::Error>());
}
"#,
    );
}

#[test]
fn rejects_ambiguous_dispatch_and_nonstandard_shared_sources() {
    let dir = tempfile::tempdir().unwrap();
    for bad in [
        SHARED.replace("use std::sync::Arc as Shared;", "struct Shared<T>(T);"),
        SHARED.replace("Shared<Problem>", "Shared<Label>"),
        SHARED.replace("Shared<Problem>", "Shared<Shared<Problem>>"),
        SHARED.replace(
            "Pass(Shared<Problem>)",
            "Pass(#[from] std::sync::Arc<Problem>)",
        ),
        SHARED.replace("impl Print for Tag", "impl Custom for Tag"),
        SHARED.replace("impl Print for Tag", "#[cfg(unix)] impl Print for Tag"),
        SHARED.replace("impl Print for Tag", "impl Print for super::data::Problem"),
        format!("{SHARED} impl Label {{fn as_display(&self) -> u8 {{ 0 }} }}"),
        SHARED.replace("out.write_str(self.0)", "unsafe { out.write_str(self.0) }"),
    ] {
        fixture(dir.path(), MANIFEST, &bad);
        assert!(
            project::convert(dir.path(), "sample", Some("crate::example"), false, None).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn parameterized_sources_require_a_closed_result_and_verified_dependency_identity() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path();
    let manifest = format!("{MANIFEST}serde_json='1'\n");
    fixture(input, &manifest, PARAMETRIC);
    let convert = || project::convert(input, "sample", Some("crate::validate"), false, None);
    assert!(convert().is_err());
    for lock in [
        LOCK.replace("e7e9cc8b", "00000000"),
        LOCK.replace("fe519792", "00000000"),
        LOCK.replace("thiserror-impl", "other"),
        LOCK.replace("1.0.154", "1.0.155"),
        LOCK.replace("\"serde_json\",\"thiserror\"", "\"thiserror\""),
        format!("{LOCK}\n[[package]]\nname='serde_json'"),
    ] {
        fs::write(input.join("Cargo.lock"), lock).unwrap();
        assert!(convert().is_err());
    }
    fs::write(input.join("Cargo.lock"), LOCK).unwrap();
    for bad in [
        format!("{manifest}[workspace]\n"),
        format!("{manifest}[target.'cfg(unix)'.dependencies]\nserde_json='1'"),
        format!("{manifest}serde-json='1'"),
        format!("{manifest}alt={{package='serde_json',version='1'}}"),
        format!("{manifest}[patch.crates-io]\nserde_json={{path='custom'}}"),
        manifest.replace("serde_json='1'", "serde_json={path='alternate'}"),
    ] {
        fixture(input, &bad, PARAMETRIC);
        assert!(convert().is_err(), "{bad}");
    }
    for bad in [
        PARAMETRIC.replace(
            "mod failures {",
            "mod failures { use foreign as serde_json;",
        ),
        PARAMETRIC.replace("mod failures {", "mod failures { struct __CrabsdenCause;"),
        PARAMETRIC.replace("input: &str", "extra: Trouble, input: &str"),
        PARAMETRIC.replace("input: &str", "__CrabsdenCause: u8, input: &str"),
        PARAMETRIC.replace("Tag(u16)", "Tag(#[from] std::io::Error)"),
        PARAMETRIC.replace("Document(#[from]", "Document(#[source]"),
        PARAMETRIC.replace("Document(#[from]", "Document(#[cfg(unix)] #[from]"),
        PARAMETRIC.replace("fn validate(", "fn validate<T>("),
        PARAMETRIC.replace("Trouble::Tag(n)", "Trouble::Document(todo!())"),
        PARAMETRIC.replace("Err(Trouble::Tag(n))", "Err(n.into())"),
        PARAMETRIC.replace("let n =", "let _ = std::mem::size_of::<Trouble>(); let n ="),
        PARAMETRIC.replace("let n =", "let _ = Err(Trouble::Tag(6)); let n ="),
        PARAMETRIC.replace("let n =", "let _ = validate(input); let n ="),
        PARAMETRIC.replace("let n =", "let _ = other()?; let n =")
            + "fn other()->Result<(),std::io::Error>{Ok(())}",
        PARAMETRIC.replace(
            "input.parse::<u16>().map_err(|_| Trouble::Tag(0))?",
            "input.parse::<u16>()?",
        ),
        format!(
            "{PARAMETRIC} impl From<u8> for Trouble {{ fn from(n:u8) -> Self {{ Self::Tag(n as u16) }} }}"
        ),
        format!("use suspicious::Trait as _; {PARAMETRIC}"),
        format!("trait Custom {{ fn map_err(&self); }} {PARAMETRIC}"),
    ] {
        fixture(input, &manifest, &bad);
        assert!(convert().is_err(), "{bad}");
    }
}

const GRAPH: &str = r#"
use checks::step as check;
pub fn evaluate(value: u8) -> Result<u8, Fault> {
    let n = check(value)?;
    if n > 20 { check(n) } else { Ok(twice(n)) }
}
fn twice(n:u8) -> u8 { n * 2 }
mod checks {
    use super::Fault as Failure;
    pub fn step(value: u8) -> Result<u8, Failure> {
        match value {
            0 => Err(Failure::Empty),
            1 => Err(Failure::Invalid(value)),
            _ => super::next(value),
        }
    }
}
fn next(n:u8) -> Result<u8, Fault> {
    n.checked_sub(1).ok_or_else(|| Fault::Invalid(n))
}
#[derive(Debug, thiserror::Error)]
pub enum Fault {
    #[error("bad number {0}")]
    Invalid(u8),
    #[error("empty")]
    Empty,
    #[error("document {0}")]
    Document(#[from] serde_json::Error),
}
"#;

fn graph_fixture(dir: &Path, source: &str, archive: bool) {
    let mut manifest = format!("{MANIFEST}serde_json='1'\n");
    let mut lock = LOCK.to_owned();
    if archive {
        manifest.push_str("zip={version='4.6',default-features=false,features=['deflate']}\n");
        lock = lock.replace("[\"serde_json\",", "[\"zip\",\"serde_json\",");
        lock.push_str(
            r#"
[[package]]
name="zip"
version="4.6.1"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="caa8cd6af31c3b31c6631b8f483848b91589021b28fffe50adada48d4f4d2ed1"
"#,
        );
    }
    fixture(dir, &manifest, source);
    fs::write(dir.join("Cargo.lock"), lock).unwrap();
}

fn graph_projection(
    dir: &Path,
    source: &str,
    archive: bool,
    checks: &str,
) -> crabsden::modules::ErrorParameter {
    let input = dir.join("input");
    graph_fixture(&input, source, archive);
    let convert = |total| project::convert(&input, "graph", Some("crate::evaluate"), total, None);
    assert_eq!(convert(true).unwrap_err().code, "error-contract");
    let pkg = convert(false).unwrap();
    let p = pkg
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .error_parameter
        .clone()
        .unwrap();
    assert_eq!(
        p.functions,
        ["crate::evaluate", "crate::next", "crate::checks::step"]
    );
    assert_eq!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("omits unused foreign From")),
        archive
    );
    let out = dir.join("rust");
    crabsden::to_rust(pkg.file("src/lib.rt").unwrap(), "graph")
        .unwrap()
        .publish(&out)
        .unwrap();
    run_projection(&out, checks);
    p
}

#[test]
fn projects_one_cause_through_resolved_calls_without_touching_plain_helpers() {
    let dir = tempfile::tempdir().unwrap();
    let p = graph_projection(
        dir.path(),
        GRAPH,
        false,
        r#"
fn main() {
    use std::{error::Error,io};
    use graph::{evaluate,Fault};
    assert_eq!(evaluate::<io::Error>(5).unwrap(),8);
    assert_eq!(evaluate::<io::Error>(24).unwrap(),22);
    assert_eq!(evaluate::<io::Error>(0).unwrap_err().to_string(),"empty");
    assert_eq!(evaluate::<io::Error>(1).unwrap_err().to_string(),"bad number 1");
    let cause:Fault<io::Error>=io::Error::other("broken").into();
    assert_eq!(cause.to_string(),"document broken");
    assert!(cause.source().unwrap().is::<io::Error>());
}
"#,
    );
    assert!(p.omitted_from.is_empty() && p.additional.is_empty());
}

fn mixed() -> String {
    GRAPH.replace(
        "    Empty,",
        r#"
    Empty,
    #[error("io {0}")]
    File(#[from] std::io::Error),
    #[error("archive {0}")]
    Archive(#[from] zip::result::ZipError),"#,
    )
}

#[test]
fn competing_payloads_keep_distinct_sources_and_concrete_from() {
    let dir = tempfile::tempdir().unwrap();
    let p = graph_projection(
        dir.path(),
        &mixed(),
        true,
        r#"
fn main() {
    use std::{error::Error,io,num::{ParseIntError,ParseFloatError}};
    type Fault=graph::Fault<ParseFloatError,ParseIntError>;
    assert_eq!(graph::evaluate::<ParseFloatError,ParseIntError>(8).unwrap(),14);
    let inner=Fault::Archive("".parse::<f32>().unwrap_err());
    assert!(inner.source().unwrap().is::<ParseFloatError>());
    let other=Fault::Document("".parse::<i32>().unwrap_err());
    assert!(other.source().unwrap().is::<ParseIntError>());
    let concrete:Fault=io::Error::other("broken").into();
    assert_eq!(concrete.to_string(),"io broken");
    assert!(concrete.source().unwrap().is::<io::Error>());
}
"#,
    );
    assert_eq!(p.argument, "zip::result::ZipError");
    assert_eq!(p.additional[0].argument, "serde_json::Error");
    assert_eq!(p.omitted_from, ["Archive", "Document"]);
}

#[test]
fn rejects_indirect_or_unverified_conversions_and_payload_escapes() {
    let dir = tempfile::tempdir().unwrap();
    let convert = || project::convert(dir.path(), "graph", Some("crate::evaluate"), false, None);
    for bad in [
        mixed().replace(
            "let n = check(value)?;",
            "let indirect = check; let n = indirect(value)?;",
        ),
        mixed().replace("let n = check(value)?;", "let n = check::<u8>(value)?;"),
        mixed().replace("let n = check(value)?;", "let n = check(value).unwrap();"),
        mixed().replace(
            "let n = check(value)?;",
            "let _ = format!(\"{:?}\",check(value)); let n = check(value)?;",
        ),
        mixed().replace(
            "let n = check(value)?;",
            "let _ = || check(value); let n = check(value)?;",
        ),
        mixed().replace(
            "let n = check(value)?;",
            "let _ = check(value); let n = check(value)?;",
        ),
        mixed().replace(
            "Err(Failure::Empty)",
            "Err(Failure::Document(value.into()))",
        ),
        mixed().replace("Err(Failure::Empty)", "Err(value.into())"),
        mixed().replace(
            "super::next(value)",
            "super::next(value).map_err(Into::into)",
        ),
        mixed().replace(
            "n.checked_sub(1)",
            "{ let __CrabsdenCause2 = 1; n }.checked_sub(1)",
        ),
        mixed().replace("zip::result::ZipError", "serde_json::Error"),
        format!("mod zip {{}} {}", mixed()),
    ] {
        graph_fixture(dir.path(), &bad, true);
        assert!(convert().is_err(), "{bad}");
    }
    graph_fixture(dir.path(), &mixed(), true);
    let path = dir.path().join("Cargo.lock");
    let lock = fs::read_to_string(&path).unwrap();
    for bad in [
        lock.replace("caa8cd6a", "00000000"),
        lock.replace("4.6.1", "4.6.2"),
        lock.replace("\"zip\",", ""),
    ] {
        fs::write(&path, bad).unwrap();
        assert!(convert().is_err());
    }
}

#[test]
fn local_wrapper_retains_the_inner_conversion_and_downcast() {
    let dir = tempfile::tempdir().unwrap();
    let source = GRAPH
        .replace("Fault", "Outer")
        .replace(
            "Document(#[from] serde_json::Error),",
            r#"
            Nested(#[from] Fault),
        }
        #[derive(Debug, thiserror::Error)]
        pub enum Fault {
            #[error("detail {0}")]
            Document(#[from] serde_json::Error),"#,
        )
        .replace("fn evaluate(value: u8)", "fn evaluate<'a>(input: &'a u8)")
        .replace("let n = check(value)?;", "let n = check(*input)?;");
    let p = graph_projection(
        dir.path(),
        &source,
        false,
        r#"
fn main() {
    use std::{error::Error,io};
    use graph::{evaluate,Fault,Outer};
    assert_eq!(evaluate::<io::Error>(&5).unwrap(),8);
    let cause:Fault<io::Error>=io::Error::other("broken").into();
    let outer:Outer<io::Error>=cause.into();
    assert_eq!(outer.to_string(),"document detail broken");
    let inner=outer.source().unwrap().downcast_ref::<Fault<io::Error>>().unwrap();
    assert!(inner.source().unwrap().is::<io::Error>());
}
"#,
    );
    assert_eq!(p.wrapper.as_deref(), Some("crate::Outer"));
    assert_eq!(p.type_path, "crate::Fault");
    let input = dir.path().join("input");
    for bad in [
        source.replace("Nested(#[from]", "Nested(#[source]"),
        source.replace(
            "Nested(#[from] Fault),",
            r#"Nested(#[from] Fault),
            #[error("other")] Other(std::sync::Arc<Fault>),"#,
        ),
        source.replace(
            "let n = check(*input)?;",
            "let _ = std::mem::size_of::<Fault>(); let n = check(*input)?;",
        ),
        source.replace(
            "Err(Failure::Empty)",
            "Err(Failure::Nested(super::Fault::from(value)))",
        ),
    ] {
        graph_fixture(&input, &bad, false);
        assert!(project::convert(&input, "graph", Some("crate::evaluate"), false, None).is_err());
    }
}

#[test]
fn only_known_file_residuals_may_use_a_retained_io_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let source = format!(
        "use std::io::{{Seek,Read,SeekFrom}}; {}",
        mixed()
            .replace(
                "fn evaluate(value: u8)",
                "fn evaluate(file: &mut std::fs::File)"
            )
            .replace(
                "let n = check(value)?;",
                r#"
            file.seek(SeekFrom::Start(0))?;
            let mut input=[0u8;1];
            file.read_exact(&mut input)?;
            let n = check(input[0])?;
        "#
            )
    );
    graph_projection(
        dir.path(),
        &source,
        true,
        r#"
fn main() {
    use std::{fs::File,num::{ParseIntError,ParseFloatError}};
    let mut input=File::open("src/main.rs").unwrap();
    assert_eq!(graph::evaluate::<ParseFloatError,ParseIntError>(&mut input).unwrap(),18);
}
"#,
    );
    let input = dir.path().join("input");
    for bad in [
        source.replace("file.seek(", "let file = 0; file.seek("),
        source.replace("file.seek(", "(file).seek("),
        source.replace("File(#[from]", "File(#[source]"),
        format!("trait Other {{fn seek(&mut self);}} {source}"),
    ] {
        graph_fixture(&input, &bad, true);
        assert!(project::convert(&input, "graph", Some("crate::evaluate"), false, None).is_err());
    }
}
