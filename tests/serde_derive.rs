use crabsden::{batch, project};
use sha2::{Digest, Sha256};
use std::fs;
use tempfile::TempDir;

const MANIFEST: &str = r#"[package]
name = "sample"
edition = "2024"
version = "0.1.0"
[dependencies]
serde = { version = "1", features = ["derive"] }
"#;
const SIMPLE: &str = r#"use serde::Serialize;
#[derive(Clone, Serialize)]
pub struct Reading(pub u8);
pub fn value(r: Reading) -> u8 { r.clone().0 }
"#;

fn fixture(manifest: &str, source: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("Cargo.toml"), manifest).unwrap();
    fs::write(dir.path().join("src/lib.rs"), source).unwrap();
    fs::write(
        dir.path().join("build.rs"),
        "compile_error!(\"input build\");",
    )
    .unwrap();
    dir
}

fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))
}

#[test]
fn namespace_reexports_cannot_introduce_a_serialization_extension_trait() {
    let source = r#"
use std::fs as storage;
#[derive(serde::Serialize)]
pub struct Samples { pub data: Vec<u8> }
mod stats {
    use super::{Samples, storage as files};
    pub fn count(s: &Samples) -> usize { s.data.iter().map(|v| usize::from(*v)).sum() }
}"#;
    let convert = |text: &str| {
        let dir = fixture(MANIFEST, text);
        project::convert(
            dir.path(),
            "sample",
            Some("crate::stats::count"),
            false,
            None,
        )
    };
    let pkg = convert(source).unwrap();
    assert_eq!(
        pkg.report()
            .resolution
            .as_ref()
            .unwrap()
            .serde_omissions
            .len(),
        1
    );
    for path in ["external::fs", "std::fs::Unknown", "unknown::SerializeExt"] {
        assert!(convert(&source.replace("std::fs", path)).is_err(), "{path}");
    }
}

#[test]
fn standalone_tool_cannot_borrow_serde_from_the_neighboring_crate() {
    let dir = fixture(MANIFEST, "");
    let root = dir.path().join("tool.rs");
    fs::write(&root, format!("{SIMPLE}\nfn main() {{}}")).unwrap();
    let error = project::convert(&root, "sample", Some("crate::value"), false, None).unwrap_err();
    assert_eq!(error.code, "unsupported-derive");
    assert!(error.message.contains("standalone"));
}

#[test]
fn preserves_ordinary_derives_and_records_exact_edits_in_declaring_file() {
    let dir = fixture(
        MANIFEST,
        r#"mod readings;
use readings::{Reading, Scale};
pub fn value(r: &Reading, scale: Scale) -> u8 {
    if scale == Scale::Double { r.clone().0.saturating_mul(2) } else { r.0 }
}
"#,
    );
    let source = r#"// μ
use ::serde::{self as wire, Serialize as Save};
use wire::Deserialize as Load;
#[derive(Clone, /* before */ Save, Load,)]
#[serde(transparent)]
pub struct Reading(pub u8);
#[derive(Debug, PartialEq)]
#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scale { Double, Single }
"#;
    fs::write(dir.path().join("src/readings.rs"), source).unwrap();
    let pkg = project::convert(dir.path(), "sample", Some("value"), false, None).unwrap();
    let report = pkg.report();
    let resolution = report.resolution.as_ref().unwrap();
    assert_eq!(
        resolution.sources[std::path::Path::new("Cargo.toml")],
        hash(MANIFEST)
    );
    assert!(
        report
            .obligations
            .iter()
            .any(|o| o.contains("serialization API") && o.contains("restore"))
    );
    let edits = &resolution.serde_omissions;
    assert_eq!(edits.len(), 2);
    assert_eq!(edits[0].type_path, "crate::readings::Reading");
    assert_eq!(edits[0].derives, ["serde::Deserialize", "serde::Serialize"]);
    assert_eq!(edits[0].derive_aliases, ["Load", "Save", "wire"]);
    assert_eq!(
        edits[0].attributes[0].original,
        "#[derive(Clone, /* before */ Save, Load,)]"
    );
    assert!(
        edits[0].attributes[0]
            .replacement
            .as_ref()
            .unwrap()
            .contains("Clone")
    );
    assert_eq!(edits[1].type_path, "crate::readings::Scale");
    assert_eq!(edits[1].derives, ["serde::Serialize"]);
    assert!(
        edits[1]
            .attributes
            .iter()
            .all(|edit| edit.replacement.is_none())
    );
    for omission in edits {
        assert_eq!(omission.source, std::path::Path::new("src/readings.rs"));
        assert_eq!(resolution.sources[&omission.source], hash(source));
        assert_eq!(
            omission.item_sha256,
            hash(&source[omission.start..omission.end])
        );
        assert_eq!(omission.attributes.len(), 2);
        for change in &omission.attributes {
            assert!(change.start >= omission.start && change.end <= omission.end);
            assert_eq!(change.original, &source[change.start..change.end]);
            assert_eq!(change.sha256, hash(&change.original));
        }
    }
    let text = pkg.file("src/lib.rt").unwrap();
    let expected: syn::File = syn::parse_quote! {
        pub fn value(r: &crate::Reading, scale: crate::Scale) -> u8 {
            if scale == crate::Scale::Double { r.clone().0.saturating_mul(2) } else { r.0 }
        }
        #[derive(Clone)] pub struct Reading(pub u8);
        #[derive(Debug, PartialEq)] pub enum Scale { Double, Single }
    };
    assert_eq!(syn::parse_file(text).unwrap().items, expected.items);
    let pairs = dir.path().join("out");
    let result = batch::require_all(&dir.path().join("src/lib.rs"), &pairs, false).unwrap();
    assert_eq!(result.converted, 1);
    assert_eq!(&result.inventory.files[0].resolutions["value"], resolution);
    assert_eq!(
        fs::read_to_string(dir.path().join("src/readings.rs")).unwrap(),
        source
    );
}

#[test]
fn qualifies_only_function_slices_and_rejects_proof_discovery() {
    let dir = fixture(MANIFEST, SIMPLE);
    assert!(project::convert(dir.path(), "sample", None, false, None).is_err());
    assert!(crabsden::to_rattle(SIMPLE, "sample", Some("value"), false, None).is_err());
    let proof = dir.path().join("proofs");
    fs::create_dir(&proof).unwrap();
    fs::write(
        proof.join("request.json"),
        r#"{"scope":{"roots":["value"]}}"#,
    )
    .unwrap();
    for selector in ["value", "crate::value"] {
        for bundle in [None, Some(proof.as_path())] {
            let err =
                project::convert(dir.path(), "sample", Some(selector), false, bundle).unwrap_err();
            assert_eq!(err.code, "unsupported-derive");
            assert!(err.message.contains("Anneal"));
        }
    }
    assert_eq!(project::inspect(dir.path()).unwrap().eligible, 0);
}

#[test]
fn requires_unambiguous_imports_and_a_direct_derive_dependency() {
    for manifest in [
        MANIFEST.replace("2024", "2015"),
        MANIFEST.replace("\"1\"", "\"2\""),
        MANIFEST.replace("derive", "std"),
        MANIFEST.replace("features", "path = 'other', features"),
        MANIFEST.replace("features", "package = 'other', features"),
        MANIFEST.replace("features", "optional = true, features"),
        format!("{MANIFEST}[patch.crates-io]\nserde = {{ path='other' }}"),
        format!("{MANIFEST}[target.'cfg(unix)'.dependencies]\nserde='1'"),
        format!("{MANIFEST}[dev-dependencies]\nserde='1'"),
        format!("{MANIFEST}[lib]\nedition='2015'"),
    ] {
        let dir = fixture(&manifest, SIMPLE);
        assert!(
            project::convert(dir.path(), "sample", Some("crate::value"), false, None).is_err(),
            "{manifest}"
        );
    }
    for prefix in [
        "use other::Serialize;",
        "use other as serde;",
        "mod serde {}",
        "extern crate different as serde;",
        "use vendor::derive;",
        "use serde::*;",
        "macro_rules! Serialize { () => {} }",
        "macro_rules! serde { () => {} }",
        "macro_rules! derive { () => {} }",
        "#[cfg(unix)]",
        "#[cfg_attr(unix, allow(dead_code))]",
    ] {
        let dir = fixture(MANIFEST, &format!("{prefix}\n{SIMPLE}"));
        assert!(
            project::convert(dir.path(), "sample", Some("crate::value"), false, None).is_err(),
            "{prefix}"
        );
    }
}

#[test]
fn rejects_active_or_malformed_helpers_and_unrelated_derives() {
    for attr in [
        "#[serde(serialize_with = \"write\")]",
        "#[serde(crate = \"other\")]",
        "#[serde(transparent, transparent)]",
        "#[serde(transparent)] #[serde(transparent)]",
        "#[serde{transparent}]",
        "#[serde(rename_all = \"wrong\")]",
        "#[serde(deny_unknown_fields)]",
        "#[derive(serde::Serialize)]",
        "#[derive(thiserror::Error)]",
        "#[derive(other::Serialize)]",
        "#[cfg(unix)]",
        "#[cfg_attr(unix, serde(transparent))]",
        "#[rewrite]",
    ] {
        let source = SIMPLE.replace("pub struct", &format!("{attr} pub struct"));
        let dir = fixture(MANIFEST, &source);
        assert!(
            project::convert(dir.path(), "sample", Some("crate::value"), false, None).is_err(),
            "{attr}"
        );
    }
    for source in [
        SIMPLE.replace("Clone, Serialize", "Clone, Serialize, Make"),
        SIMPLE.replace("pub u8", "#[serde(skip)] pub u8"),
        SIMPLE.replace("pub u8", "#[cfg(unix)] pub u8"),
        SIMPLE.replace("derive(Clone, Serialize)", "derive{Clone, Serialize}"),
        SIMPLE.replace("use serde::Serialize;", "use other::Serialize;"),
        SIMPLE.replace("use serde::Serialize;", ""),
        SIMPLE.replace("Reading(pub u8)", "Reading<T>(pub T)"),
    ] {
        let dir = fixture(MANIFEST, &source);
        assert!(
            project::convert(dir.path(), "sample", Some("crate::value"), false, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn rejects_serialization_uses_including_indirect_and_ambiguous_dispatch() {
    for body in [
        "r.serialize(0)",
        "Reading::deserialize(0)",
        "<Reading>::deserialize_in_place(0, &mut r)",
        "Serialize::serialize(&r, 0)",
        "serde_json::to_vec(&r).unwrap()[0]",
        "fn through<T: Serialize>(_: T) -> u8 { 0 } through(r)",
        "fn bound<T: wire::Serialize>(_: T) -> u8 { 0 } bound(r)",
        "vec![r.serialize(0)][0]",
        "via(r)",
        "r.len()",
    ] {
        let mut source = SIMPLE.replace("r.clone().0", body);
        source.push_str("use serde as wire;");
        if body.contains("via") {
            source.push_str("fn via(r: Reading) -> u8 { r.serialize(0) }");
        }
        if body.contains("len") {
            source.push_str("trait Size { fn len(&self) -> u8; } impl<T: Serialize> Size for T { fn len(&self) -> u8 { 1 } }");
        }
        let dir = fixture(MANIFEST, &source);
        assert!(
            project::convert(dir.path(), "sample", Some("crate::value"), false, None).is_err(),
            "{body}"
        );
    }
}

#[test]
fn omitted_impls_cannot_switch_method_receivers() {
    let data =
        "#[derive(serde::Serialize)] pub struct Reading; impl Reading { fn len(&self)->u8 { 1 } }";
    let blanket = "impl<T: serde::Serialize> Size for T { fn len(self) -> u8 { 2 } }";
    for (receiver, scope) in [
        ("Reading", format!("trait Size {{ fn len(self)->u8; }} const _: () = {{ {blanket} }};")),
        ("Reading", format!("trait Size {{ fn len(self)->u8; }} fn unused() {{ {blanket} }}")),
        ("&&Reading", "trait Size: serde::Serialize { fn len(self)->u8; } impl Size for &&Reading { fn len(self)->u8 { 2 } }".into()),
        ("Reading", "use extensions::Size as _;".into()),
        ("Reading", "use extensions::Size;".into()),
    ] {
        let source = format!("{data} {scope} pub fn value(r: {receiver})->u8 {{ r.len() }}");
        let dir = fixture(&format!("{MANIFEST}extensions = '1'\n"), &source);
        let result = project::convert(dir.path(), "sample", Some("crate::value"), false, None);
        assert_eq!(result.unwrap_err().code, "unsupported-derive", "{scope}");
    }
}

#[test]
fn rejects_aliases_conflicting_with_cargo_names() {
    let source = "use serde as wire; use wire::Serialize as Save; #[derive(Save)] pub struct Item(pub u8); pub fn value(i:Item)->u8 { i.0 }";
    let dir = fixture(
        MANIFEST,
        &source.replace("{ i.0 }", "{ i.0.saturating_add(1) }"),
    );
    project::convert(dir.path(), "sample", Some("crate::value"), false, None).unwrap();
    for extra in [
        "wire='1'",
        "Save='1'",
        "[dev-dependencies]\nwire='1'",
        "[lib]\nname='wire'",
    ] {
        let dir = fixture(&format!("{MANIFEST}{extra}\n"), source);
        let result = project::convert(dir.path(), "sample", Some("crate::value"), false, None);
        assert_eq!(result.unwrap_err().code, "unsupported-derive", "{extra}");
    }
}

#[test]
fn selected_function_is_independent_of_unreached_serialization_code() {
    let source = r#"
    #[derive(::serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Reading { pub level: u8 }
    impl Reading {
        pub fn parse(bytes: &[u8]) -> Reading { serde_json::from_slice(bytes).unwrap() }
        pub fn level(&self) -> u8 { self.level }
    }
    pub fn value(r: Reading) -> u8 { r.level() }
    pub fn parse(bytes: &[u8]) -> Reading { Reading::parse(bytes) }
    "#;
    let dir = fixture(MANIFEST, source);
    let pkg = project::convert(dir.path(), "sample", Some("value"), false, None).unwrap();
    assert!(!pkg.file("src/lib.rt").unwrap().contains("parse"));
    assert!(project::convert(dir.path(), "sample", Some("parse"), false, None).is_err());
    let source = SIMPLE.replace("r.clone().0", "r.len()");
    for blanket in [
        "type Identity<T> = T; impl<T: Serialize> Size for Identity<T>",
        "impl Size for &Reading where Reading: Serialize",
    ] {
        let dir = fixture(
            MANIFEST,
            &format!(
                "{source} trait Size {{ fn len(&self) -> u8; }} {blanket} {{ fn len(&self) -> u8 {{ 1 }} }}"
            ),
        );
        let err =
            project::convert(dir.path(), "sample", Some("crate::value"), false, None).unwrap_err();
        assert_eq!(err.code, "unsupported-derive");
    }
}

const MANUAL: &str = r#"
use serde::{Serialize as Save, Serializer};
use crate::Report as Local;
impl Save for Local {
    fn serialize<S: Serializer>(&self, writer: S) -> Result<S::Ok, S::Error> {
        writer.serialize_u8(self.0)
    }
}
"#;

#[test]
fn unused_manual_serialization_records_the_impl_source_and_subject_separately() {
    let dir = fixture(
        MANIFEST,
        r#"
        mod wire;
        pub struct Report(pub u8);
        pub fn value(r: Report) -> u8 { r.0 }
    "#,
    );
    let path = dir.path().join("src/wire.rs");
    fs::write(&path, MANUAL).unwrap();
    let pkg = project::convert(dir.path(), "sample", Some("crate::value"), false, None).unwrap();
    let resolution = pkg.report().resolution.as_ref().unwrap();
    let [entry] = resolution.serde_omissions.as_slice() else {
        panic!("missing manual impl")
    };
    assert_eq!(entry.type_path, "crate::Report");
    assert_eq!(entry.source, std::path::Path::new("src/wire.rs"));
    assert_eq!(resolution.sources[&entry.source], hash(MANUAL));
    assert_eq!(entry.implementation.as_deref(), Some("serde::Serialize"));
    assert!(entry.attributes.is_empty() && entry.derives.is_empty());
    assert_eq!(entry.derive_aliases, ["Save"]);
    let exact = &MANUAL[entry.start..entry.end];
    assert!(exact.starts_with("impl Save for Local") && exact.ends_with('}'));
    assert_eq!(entry.item_sha256, hash(exact));
    assert!(!pkg.file("src/lib.rt").unwrap().contains("serialize"));
    assert!(project::convert(dir.path(), "sample", None, false, None).is_err());
    let proof = dir.path().join("proofs");
    fs::create_dir(&proof).unwrap();
    fs::write(
        proof.join("request.json"),
        r#"{"scope":{"roots":["value"]}}"#,
    )
    .unwrap();
    let err =
        project::convert(dir.path(), "sample", Some("crate::value"), false, None).unwrap_err();
    assert!(err.message.contains("Anneal"));
}

#[test]
fn manual_impl_cannot_hide_active_declarations_or_selected_serialization() {
    let source =
        format!("{MANUAL} pub struct Report(pub u8); pub fn value(r: Report) -> u8 {{ r.0 }}");
    for bad in [
        source.replace("r.0 }", "r.serialize(0) }"),
        source.replace("r.0 }", "Save::serialize(&r, 0) }"),
        source.replace("r.0 }", "fn require<T:Save>(_:T)->u8 {0} require(r) }"),
        source.replace("impl Save", "#[cfg(unix)] impl Save"),
        source.replace("fn serialize", "#[rewrite] fn serialize"),
        source.replace("writer.serialize_u8", "hidden!(); writer.serialize_u8"),
        source.replace(
            "writer.serialize_u8",
            "impl Report { fn extra(&self) {} } writer.serialize_u8",
        ),
        source.replace("use serde::", "use different::"),
        source.replace("use serde::", "use external as serde; use serde::"),
        source.replace(
            "impl Save for Local",
            "impl Save for Local where Local: Sized",
        ),
        format!("{source} trait Gate {{}} impl<T: Save> Gate for T {{}}"),
    ] {
        let dir = fixture(MANIFEST, &bad);
        assert!(
            project::convert(dir.path(), "sample", Some("crate::value"), false, None).is_err(),
            "{bad}"
        );
    }
    let dir = fixture(&MANIFEST.replace("derive", "std"), &source);
    assert!(project::convert(dir.path(), "sample", Some("crate::value"), false, None).is_err());
}

#[test]
fn unrelated_imports_cannot_supply_resolved_variants_constructors_or_integer_operations() {
    let manifest = format!("{MANIFEST}extensions = '1'\n");
    let source = r#"
        use extensions::Extras as _;
        #[derive(serde::Serialize)]
        pub struct Meter { pub count: u8 }
        impl Meter { pub fn new(count: u8) -> Self { Self { count } } }
        pub enum View { Fresh, Used(Meter) }
        impl View {
            pub fn reset(self) -> Self {
                match self { Self::Fresh => Self::Fresh, Self::Used(_) => Self::Fresh }
            }
        }
        pub fn value(m: Meter) -> View {
            View::reset(View::Used(Meter::new(m.count.saturating_add("2".parse().unwrap()))))
        }
    "#;
    let dir = fixture(&manifest, source);
    let pkg = project::convert(dir.path(), "sample", Some("crate::value"), false, None).unwrap();
    let text = pkg.file("src/lib.rt").unwrap();
    assert!(
        text.contains("fn new") && text.contains("saturating_add") && !text.contains("extensions")
    );
    for bad in [
        source.replace("View::reset(", "let m = m; View::reset("),
        source.replace("m.count.saturating_add", "m.saturating_add"),
        source.replace("m.count.saturating_add", "m.count.extra"),
        source.replace("Meter::new", "Meter::other"),
        source.replace("pub count: u8", "pub count: Wrapper") + "pub struct Wrapper(u8);",
        source.replace("\"2\".parse()", "m.parse()"),
        source.replace("\"2\".parse()", "vec![\"2\"][0].parse()"),
    ] {
        let dir = fixture(&manifest, &bad);
        let err =
            project::convert(dir.path(), "sample", Some("crate::value"), false, None).unwrap_err();
        assert_eq!(err.code, "unsupported-derive", "{bad}");
    }
}

const PASSIVE: &str = r#"
    use sha2::{Digest as HashApi, Sha256};
    use serde::{Serializer, ser::SerializeStruct as _};
    use flate2::{Compression, write::GzEncoder};
    use serde_json::{Value as Document, json as object};
    #[derive(serde::Serialize, Clone)]
    pub struct Gauge(u8);
    impl Gauge { fn new(n:u8) -> Self { Gauge(n) } }
    pub fn value(g: Gauge) -> u8 { Gauge::new(g.clone().0).0 }
"#;

const LOCK: &str = r#"version=4
[[package]]
name="sample"
version="0.1.0"
dependencies=["sha2","serde","flate2","serde_json"]
[[package]]
name="serde_json"
version="1.0.154"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="e7e9cc8b1b85264074fbcc02a88680c4096b1e47df8f739dceb03bf482f04bd6"
[[package]]
name="sha2"
version="0.10.9"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="a7507d819769d01a365ab707794a4084392c824f54a7a6a7862f8c3d0892b283"
dependencies=["digest"]
[[package]]
name="digest"
version="0.10.7"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="9ed9a281f7bc9b7576e61468ba615a66a5c8cfdff42420a70aa82701a3b1e292"
dependencies=["crypto-common"]
[[package]]
name="crypto-common"
version="0.1.7"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="78c8292055d1c1df0cce5d180393dc8cce0abec0a7102adb6c7b1eef6016d60a"
[[package]]
name="serde"
version="1.0.229"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="4148590afebada386688f18773da617792bf2ef03ffc1e4cbd2b1d45b023e0ba"
dependencies=["serde_core"]
[[package]]
name="serde_core"
version="1.0.229"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="67dca2c9c51e58a4791a4b1ed58308b39c64224d349a935ab5039aa360942a48"
[[package]]
name="flate2"
version="1.1.10"
source="registry+https://github.com/rust-lang/crates.io-index"
checksum="6e634e2e0ebac1ee034020da1ca582e17ffe4e0f5e985823721e168928136dcb"
"#;

fn dependencies() -> String {
    format!("{MANIFEST}sha2='0.10'\nflate2='1'\nserde_json='1'\n")
}

#[test]
fn serialization_imports_beside_digest_fields_need_the_pinned_dependency_graph() {
    let source = r#"
        use serde::Serialize;
        use sha2::{Digest, Sha256};
        #[derive(Serialize)]
        pub struct Packet { bytes: [u8; 32] }
        pub fn encode(input: &[u8]) -> Packet {
            Packet { bytes: Sha256::digest(input).into() }
        }
    "#;
    let dir = fixture(&dependencies(), source);
    let lock = dir.path().join("Cargo.lock");
    fs::write(&lock, LOCK).unwrap();
    let convert = || project::convert(dir.path(), "sample", Some("crate::encode"), false, None);
    let package = convert().unwrap();
    let evidence = package.report().resolution.as_ref().unwrap();
    assert_eq!(evidence.serde_omissions.len(), 1);
    assert!(evidence.sha256_adapter.is_some());
    assert_eq!(
        evidence.sources[std::path::Path::new("Cargo.lock")],
        hash(LOCK)
    );
    for changed in [
        LOCK.replace("1.0.229", "1.0.227"),
        LOCK.replace("dependencies=[\"serde_core\"]", "dependencies=[]"),
        LOCK.replace("4148590a", "0148590a"),
    ] {
        fs::write(&lock, changed).unwrap();
        assert_eq!(convert().unwrap_err().code, "unsupported-derive");
    }
}

#[test]
fn passive_dispatch_pins_public_names_and_distinguishes_adapted_uses() {
    let manifest = dependencies();
    let dir = fixture(&manifest, PASSIVE);
    fs::write(dir.path().join("Cargo.lock"), LOCK).unwrap();
    let convert = || project::convert(dir.path(), "sample", Some("crate::value"), false, None);
    let package = convert().unwrap();
    let evidence = package.report().resolution.as_ref().unwrap();
    assert_eq!(
        evidence.sources[std::path::Path::new("Cargo.lock")],
        hash(LOCK)
    );
    assert_eq!(
        evidence.sources[std::path::Path::new("Cargo.toml")],
        hash(&manifest)
    );
    assert_eq!(evidence.serde_omissions.len(), 1);
    assert!(evidence.sha256_adapter.is_none());
    let text = package.file("src/lib.rt").unwrap();
    assert!(
        text.contains("fn new")
            && !text.contains("sha2")
            && !text.contains("flate2")
            && !text.contains("serde")
    );
    assert!(evidence.json_adapter.is_none());
    fs::write(
        dir.path().join("src/lib.rs"),
        PASSIVE.replace("Gauge::new(g.clone().0).0", "let _ = Document::Null; g.0"),
    )
    .unwrap();
    let active = convert().unwrap();
    let resolved = active.report().resolution.as_ref().unwrap();
    assert!(resolved.json_adapter.is_some());
    assert_eq!(resolved.serde_omissions.len(), 1);
    let restored = crabsden::to_rust(active.file("src/lib.rt").unwrap(), "sample").unwrap();
    crabsden::checks::compile(restored).unwrap();
    for bad in [
        "g.update(0)",
        "g.serialize_field(0)",
        "g.collect_str(0)",
        "g.end()",
        "g.serialize(0)",
        "Sha256::digest(g)[0]",
        "HashApi::new()",
        "Compression::new(0)",
        "let _ = object!(g); 0",
        "let _ = Document::default(); g.0",
        "let _ = serde_json::from_slice::<Document>(b\"null\"); g.0",
        "use unknown::Override as _; g.clone().0",
        "g.new()",
        "vec![g.update(0)][0]",
        "vec![Gauge::new(g.clone().0)][0].0",
        "let other = g.clone(); Other::new(other.0).0",
        "fn hidden(g:Gauge)->u8 { g.serialize(0) } hidden(g)",
    ] {
        fs::write(
            dir.path().join("src/lib.rs"),
            PASSIVE.replace("Gauge::new(g.clone().0).0", bad),
        )
        .unwrap();
        assert!(convert().is_err(), "{bad}");
    }
    for prefix in [
        "use unknown::Override;",
        "use unknown::Override as _;",
        "extern crate different as sha2;",
        "use other as flate2;",
        "mod sha2 {}",
        "use flate2::Extra;",
        "use serde_json::Extra as Json;",
        "extern crate different as serde_json;",
    ] {
        fs::write(
            dir.path().join("src/lib.rs"),
            format!("{prefix}\n{PASSIVE}"),
        )
        .unwrap();
        assert!(convert().is_err(), "{prefix}");
    }
    fs::write(dir.path().join("src/lib.rs"), PASSIVE).unwrap();
    let proof = dir.path().join("proofs");
    fs::create_dir(&proof).unwrap();
    fs::write(
        proof.join("request.json"),
        r#"{"scope":{"roots":["value"]}}"#,
    )
    .unwrap();
    assert!(convert().unwrap_err().message.contains("Anneal"));
}

#[test]
fn passive_dispatch_rejects_overrides_and_ambiguous_or_unpinned_resolution() {
    let manifest = dependencies();
    let dir = fixture(&manifest, PASSIVE);
    let convert = || project::convert(dir.path(), "sample", Some("crate::value"), false, None);
    assert!(convert().is_err());
    let lock = dir.path().join("Cargo.lock");
    for bad in [
        LOCK.replace("0.10.9", "0.10.8"),
        LOCK.replace("9ed9a281", "00000000"),
        LOCK.replace("67dca2c9", "00000000"),
        LOCK.replace("1.1.10", "1.1.11"),
        LOCK.replace("1.0.154", "1.0.155"),
        LOCK.replace("e7e9cc8b", "00000000"),
        LOCK.replace("registry+", "git+"),
        LOCK.replace("[\"digest\"]", "[]"),
        LOCK.replace("0.1.0", "0.2.0"),
        format!("{LOCK}\n[[package]]\nname='sha2'\n"),
    ] {
        fs::write(&lock, bad).unwrap();
        assert_eq!(convert().unwrap_err().code, "unsupported-derive");
    }
    fs::write(&lock, LOCK).unwrap();
    let cargo = dir.path().join("Cargo.toml");
    for bad in [
        manifest.replace("sha2='0.10'", "sha2={package='other',version='0.10'}"),
        manifest.replace("flate2='1'", "flate2={path='elsewhere'}"),
        format!("{manifest}alias={{package='sha2',version='0.10'}}"),
        format!("{manifest}[dev-dependencies]\nflate2='1'"),
        format!("{manifest}[dev-dependencies]\nserde-json='1'"),
        manifest.replace("serde_json='1'", "serde_json={package='other',version='1'}"),
        format!("{manifest}[patch.crates-io]\ndigest={{path='other'}}"),
        format!("{manifest}[workspace]"),
    ] {
        fs::write(&cargo, bad).unwrap();
        assert_eq!(convert().unwrap_err().code, "unsupported-derive");
    }
    fs::write(&cargo, manifest).unwrap();
    fs::create_dir(dir.path().join(".cargo")).unwrap();
    fs::write(
        dir.path().join(".cargo/config.toml"),
        "[patch.crates-io]\nsha2={path='other'}",
    )
    .unwrap();
    assert_eq!(convert().unwrap_err().code, "unsupported-derive");
}
