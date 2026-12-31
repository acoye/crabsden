//! Check a fresh verifier result or compare a pinned historical record
//! against the package held in memory. Only the live path returns an audit.
//! Receipt consistency does not authenticate a verifier supplied by the caller.
use super::{Package, Result, digest, reject};
use serde::{Deserialize, Serialize, de};
use serde_json::{Value, json};
use std::collections::BTreeSet;

mod pinned;
pub use pinned::{
    ArchiveMatch, LeanRecheck, LeanReplay, compare_native, recheck_native, replay_native,
};

#[derive(Debug, Serialize)]
pub struct Audit {
    pub receipt_sha256: String,
    pub request_sha256: String,
    pub capture_sha256: String,
    pub model_manifest_sha256: String,
    pub specification_manifest_sha256: String,
    pub proof_sha256: String,
    pub elaboration_sandbox: String,
    pub canonical_root: String,
    pub axioms: Vec<String>,
    pub kernels_passed: Vec<String>,
    pub replayed_declarations: u64,
    pub experimental: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_ms: Option<u64>,
}

// Anneal hashes pretty JSON in declaration order, with defaults applied.
// Support exactly the request emitted by emit_native. Reject new options
// until their effect on the request identity and receipt has been reviewed.
#[derive(Serialize)]
struct Request<'a> {
    schema_version: u8,
    compilation: Compilation<'a>,
    scope: Value,
    proof: Proof<'a>,
}

#[derive(Serialize)]
struct Compilation<'a> {
    source_root: &'static str,
    crate_root: &'a str,
    crate_name: &'a str,
    crate_type: &'static str,
    panic: &'static str,
    edition: &'static str,
    target: &'a str,
    cfg: [(); 0],
    env: Value,
    source_files: &'a [&'a str],
}

#[derive(Serialize)]
struct Proof<'a> {
    source_root: &'a str,
    specification: &'static str,
    theorem: &'static str,
    specification_module: (),
    theorem_module: (),
    sources: Value,
}

fn request_hash(
    name: &str,
    rust: &super::Sources<'_>,
    scope: Value,
    target: &str,
    proof_root: &str,
) -> Result<String> {
    let sources = json!([
        {"module":"Spec", "path":"Spec.lean", "role":"specification"},
        {"module":"Proof", "path":"Proof.lean", "role":"proof"}
    ]);
    let request = Request {
        schema_version: 1,
        compilation: Compilation {
            source_root: ".",
            crate_root: rust.root,
            crate_name: name,
            crate_type: "lib",
            panic: "unwind",
            edition: "2024",
            target,
            cfg: [],
            env: json!({}),
            source_files: &rust.paths,
        },
        scope,
        proof: Proof {
            source_root: proof_root,
            specification: "Spec.specs",
            theorem: "Proof.verify",
            specification_module: (),
            theorem_module: (),
            sources,
        },
    };
    serde_json::to_vec_pretty(&request)
        .map(digest)
        .map_err(|_| reject("cannot encode normalized Anneal request"))
}

fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// The receipt's manifest v2 binds the specification declaration and its
// modules. The authored proof is bound separately in audit.sources. Bundled
// proof helpers use the Anneal namespace and can vary by proof template.
fn check_modules(
    audit: &Value,
    spec: &str,
    proof: &str,
    archive: Option<(&str, &str)>,
) -> Result<()> {
    let invalid = || reject("Anneal audit has missing or inconsistent Lean sources");
    let sources = audit["sources"].as_array().ok_or_else(invalid)?;
    let mut names = BTreeSet::new();
    for entry in sources {
        let name = entry["module"].as_str().ok_or_else(invalid)?;
        let hash = entry["sourceSha256"]
            .as_str()
            .filter(|s| is_hash(s))
            .ok_or_else(invalid)?;
        let role = entry["role"].as_str().ok_or_else(invalid)?;
        let matches = match (name, role) {
            ("Spec", "specification") => {
                hash == spec && audit["moduleIdentities"]["Spec"]["sourceSha256"] == hash
            }
            ("Proof", "proof") => hash == proof,
            ("Captured", "capture") => {
                audit["moduleIdentities"]["Captured"]["sourceSha256"] == hash
                    && archive.is_none_or(|(captured, _)| hash == captured)
            }
            ("Expected", "expected") => archive.is_none_or(|(_, expected)| hash == expected),
            (_, "model") => name == "Trusted" || name.starts_with("Trusted."),
            (_, "proof") => name.starts_with("Anneal."),
            _ => false,
        };
        if !names.insert(name) || !matches {
            return Err(invalid());
        }
    }
    if !["Spec", "Proof", "Captured", "Expected", "Trusted"]
        .iter()
        .all(|name| names.contains(name))
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
fn check(receipt: &[u8], pkg: &Package) -> Result<Audit> {
    check_at(receipt, pkg, &super::Layout::new(None))
}

pub(super) fn check_at(receipt: &[u8], pkg: &Package, layout: &super::Layout) -> Result<Audit> {
    Ok(validate(receipt, pkg, layout, None)?.audit)
}

// Keep the kernel input digest from the same unambiguous parse without
// changing the public audit or the representation of existing reports.
struct Validated {
    audit: Audit,
    proof_ndjson_sha256: String,
}

fn validate(
    receipt: &[u8],
    pkg: &Package,
    layout: &super::Layout,
    archive: Option<(&str, &str)>,
) -> Result<Validated> {
    let report = pkg.report();
    let missing = || reject("incomplete native Anneal package");
    let (unit, spec_sha256) = layout.selected(pkg)?;
    let target = report.crate_target.as_ref().ok_or_else(missing)?;
    let sources = super::Sources::new(target)?;
    let hash_file = |path: &str| {
        pkg.file(path)
            .map(digest)
            .filter(|hash| report.artifacts.get(path) == Some(hash))
            .ok_or_else(missing)
    };
    let rust = sources
        .paths
        .iter()
        .map(|path| {
            let hash = hash_file(path)?;
            Ok(json!({"relative_path":path, "sha256":hash}))
        })
        .collect::<Result<Vec<_>>>()?;
    let spec = hash_file(&layout.spec)?;
    let proof = hash_file(&layout.proof)?;
    let scope = json!({"kind":"selected_unit","roots":[unit.rust_function]});
    let emitted = super::request(&report.name, &sources, &unit.rust_function, &layout.root);
    if pkg.file(&layout.request) != Some(emitted.as_str())
        || hash_file(&layout.request)? != digest(&emitted)
    {
        return Err(reject("unsupported native Anneal request"));
    }
    let request = request_hash(
        &report.name,
        &sources,
        scope.clone(),
        unit.target,
        &layout.root,
    )?;
    let manifest = json!({"sources":{"Spec":spec},"specification":"Spec.specs"});
    let specification = digest(format!("{manifest:#}"));

    let Json(r) =
        serde_json::from_slice(receipt).map_err(|_| reject("invalid Anneal receipt JSON"))?;
    let a = &r["audit"];
    if r["schema_version"] != 3
        || r["status"] != "selected_unit_verified"
        || r.get("phase").is_some()
        || r.get("detail").is_some()
        || r["taint_reasons"] != json!([])
        || r["spec_warnings"] != json!([])
        || r["specification_manifest_version"] != 2
        || r["experimental"] != true
        || !matches!(
            r["elaboration_sandbox"].as_str(),
            Some("linux_bwrap" | "linux_landlock_seccomp")
        )
    {
        return Err(reject(
            "expected a clean, sandboxed Anneal schema 3 selected-unit verification",
        ));
    }
    let config = json!({
        "crate_name":report.name,"crate_root":sources.root,"declared_source_files":sources.paths,
        "crate_type":"lib","panic":"unwind","cfg":[],"env":{},"edition":"2024",
        "target":unit.target,"pointer_bits":64,"endian":"little","opt_level":0,
        "debug_assertions":false,"overflow_checks":false,"allow_foreign_exports":true,"mir_preserve_ub":true
    });
    // Every native specification requires a singleton body list and uses
    // entryProgForBody p 0. The rustc DefId can vary across captures.
    if r["configuration"] != config
        || r["scope"] != scope
        || !matches!(r["selected"].as_array().map(Vec::as_slice), Some([body])
            if body["path"] == unit.rust_function && body["body_index"] == 0 && body["def_id"].is_u64())
        || r["sources"] != Value::Array(rust)
    {
        return Err(reject(
            "Anneal receipt does not match the selected Rust source and configuration",
        ));
    }
    let invalid = || reject("inconsistent Anneal receipt digests");
    let hash = |field: &str| r[field].as_str().filter(|s| is_hash(s)).ok_or_else(invalid);
    let capture = hash("capture_sha256")?;
    let model = hash("model_manifest_sha256")?;
    let proof_ndjson = a["proofNdjsonSha256"]
        .as_str()
        .filter(|s| is_hash(s))
        .ok_or_else(invalid)?;
    hash("capture_binary_sha256")?;
    if r["request_sha256"] != request
        || r["specification_manifest_sha256"] != specification
        || spec_sha256 != spec
        || !a["conRonSha256"].as_str().is_some_and(is_hash)
        || a["bindings"]
            != json!({
                "requestSha256":request, "captureSha256":capture,
                "modelManifestSha256":model,"specificationManifestSha256":specification
            })
    {
        return Err(invalid());
    }
    check_modules(a, &spec, &proof, archive)?;
    let (canonical_root, axioms) = match unit.mir_profile {
        1 => ("Trusted.MirSemantics.UnitTheorem", vec!["propext"]),
        2 => (
            "Trusted.MirSemantics.UnitTheoremV2",
            vec!["Quot.sound", "propext"],
        ),
        _ => return Err(reject("unsupported native Anneal MIR profile")),
    };
    let failed = || reject("unexpected Anneal theorem, axioms or kernel replay evidence");
    let replayed = a["replayedDeclarations"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(failed)?;
    if a["auditMode"] != "ndjson_comparator"
        || a["subject"] != "Captured.program"
        || a["specification"] != "Spec.specs"
        || a["expected"] != "Expected.claim"
        || a["theorem"] != "Proof.verify"
        || a["canonicalRoot"] != canonical_root
        || a["axioms"] != json!(axioms)
        || a["specWarnings"] != json!([])
        || a["exactType"] != true
        || a["replay"] != true
        || a["sorryDeclarations"] != json!([])
        || a["kernelsPassed"] != json!(["con-ron"])
    {
        return Err(failed());
    }
    let total_ms = r["timing_ms"]
        .get("total")
        .map(|v| {
            v.as_u64()
                .ok_or_else(|| reject("invalid Anneal total time"))
        })
        .transpose()?;
    let audit = Audit {
        receipt_sha256: digest(receipt),
        request_sha256: request,
        capture_sha256: capture.to_owned(),
        model_manifest_sha256: model.to_owned(),
        specification_manifest_sha256: specification,
        proof_sha256: proof,
        elaboration_sandbox: r["elaboration_sandbox"]
            .as_str()
            .ok_or_else(failed)?
            .to_owned(),
        canonical_root: canonical_root.to_owned(),
        axioms: axioms.into_iter().map(String::from).collect(),
        kernels_passed: vec!["con-ron".to_owned()],
        replayed_declarations: replayed,
        experimental: true,
        total_ms,
    };
    Ok(Validated {
        audit,
        proof_ndjson_sha256: proof_ndjson.to_owned(),
    })
}

// Value normally accepts duplicate keys, including contradictory nested
// audit fields. Reject ambiguous JSON before any claim is examined.
struct Json(Value);

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: de::Deserializer<'de>>(decoder: D) -> std::result::Result<Self, D::Error> {
        decoder.deserialize_any(JsonVisitor)
    }
}

struct JsonVisitor;

impl<'de> de::Visitor<'de> for JsonVisitor {
    type Value = Json;
    fn expecting(&self, fmt: &mut std::fmt::Formatter) -> std::fmt::Result {
        fmt.write_str("JSON with unique keys")
    }
    fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> std::result::Result<Json, M::Error> {
        let mut fields = serde_json::Map::new();
        while let Some((key, Json(value))) = map.next_entry()? {
            if fields.insert(key, value).is_some() {
                return Err(de::Error::custom("duplicate receipt key"));
            }
        }
        Ok(Json(Value::Object(fields)))
    }
    fn visit_seq<S: de::SeqAccess<'de>>(self, mut seq: S) -> std::result::Result<Json, S::Error> {
        let mut values = Vec::new();
        while let Some(Json(value)) = seq.next_element()? {
            values.push(value);
        }
        Ok(Json(Value::Array(values)))
    }
    fn visit_unit<E>(self) -> std::result::Result<Json, E> {
        Ok(Json(Value::Null))
    }
    fn visit_str<E>(self, v: &str) -> std::result::Result<Json, E> {
        Ok(Json(v.into()))
    }
    fn visit_bool<E>(self, v: bool) -> std::result::Result<Json, E> {
        Ok(Json(v.into()))
    }
    fn visit_u64<E>(self, v: u64) -> std::result::Result<Json, E> {
        Ok(Json(v.into()))
    }
    fn visit_i64<E>(self, v: i64) -> std::result::Result<Json, E> {
        Ok(Json(v.into()))
    }
    fn visit_f64<E>(self, v: f64) -> std::result::Result<Json, E> {
        Ok(Json(v.into()))
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[path = "receipt/archive_tests.rs"]
mod archive_tests;

#[cfg(test)]
mod tests {
    use super::*;

    // Original inputs, with independently encoded pretty-JSON request hashes.
    // These records exercise consistency checks without invoking a verifier.
    pub(super) fn sample(loop_body: bool) -> (Package, Value) {
        let (root, source, request, theorem, axioms) = if loop_body {
            (
                "double_it",
                "#[total] pub fn double_it(n: u8) -> u16 ensures { result ≡ 2 * n } {
                    let (mut count, mut result) = (n, 0);
                    while count > 0 { count -= 1; result += 2; }
                    result
                }",
                "9e7197b14e9476b1cf45a879a43a6660e5ffb8966f27868322088df6365fc111",
                "Trusted.MirSemantics.UnitTheoremV2",
                json!(["Quot.sound", "propext"]),
            )
        } else {
            (
                "echo_byte",
                "#[total] pub fn echo_byte(b: u8) -> u8 ensures { result ≡ b } { b }",
                "3eb3a29eeeedcac8ef710aff9f7433bbe35ca898ba8e3c9dd23a01b8c6d87c24",
                "Trusted.MirSemantics.UnitTheorem",
                json!(["propext"]),
            )
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rt"), source).unwrap();
        let pkg = super::super::emit_native(dir.path(), "echo_audit", root).unwrap();
        let rust = digest(pkg.file("src/lib.rs").unwrap());
        let spec = digest(pkg.file("anneal/Spec.lean").unwrap());
        let proof = digest(pkg.file("anneal/Proof.lean").unwrap());
        let manifest = digest(format!(
            "{{\n  \"sources\": {{\n    \"Spec\": \"{spec}\"\n  }},\n  \"specification\": \"Spec.specs\"\n}}"
        ));
        let capture = digest("capture");
        let model = digest("model");
        let mut r = json!({
            "schema_version":3, "status":"selected_unit_verified", "experimental":true,
            "artifacts":"runner-only", "timing_ms":{"total":123},
            "elaboration_sandbox":"linux_landlock_seccomp", "taint_reasons":[], "spec_warnings":[],
            "scope":{"kind":"selected_unit","roots":[root]},
            "selected":[{"path":root,"def_id":3,"body_index":0}],
            "sources":[{"relative_path":"src/lib.rs","sha256":rust}],
            "configuration":{
                "crate_name":"echo_audit","crate_root":"src/lib.rs","declared_source_files":["src/lib.rs"],
                "crate_type":"lib","panic":"unwind","cfg":[],"env":{},"edition":"2024",
                "target":"x86_64-unknown-linux-gnu","pointer_bits":64,"endian":"little","opt_level":0,
                "debug_assertions":false,"overflow_checks":false,"allow_foreign_exports":true,"mir_preserve_ub":true
            },
            "request_sha256":request, "capture_sha256":capture,
            "capture_binary_sha256":digest("capture binary"),
            "model_manifest_sha256":model,"specification_manifest_sha256":manifest,
            "specification_manifest_version":2
        });
        r["audit"] = json!({
            "proofNdjsonSha256":digest("ndjson"),"conRonSha256":digest("kernel"),
            "auditMode":"ndjson_comparator", "subject":"Captured.program",
            "specification":"Spec.specs", "expected":"Expected.claim","theorem":"Proof.verify",
            "canonicalRoot":theorem,"axioms":axioms,"specWarnings":[],"exactType":true,
            "replay":true,"replayedDeclarations":11,"sorryDeclarations":[],"kernelsPassed":["con-ron"],
            "bindings":{
                "requestSha256":request,"captureSha256":capture,
                "modelManifestSha256":model,"specificationManifestSha256":manifest
            },
            "moduleIdentities":{
                "Spec":{"sourceSha256":spec},"Captured":{"sourceSha256":digest("program")}
            },
            "sources":[
                {"module":"Spec","role":"specification","sourceSha256":spec},
                {"module":"Proof","role":"proof","sourceSha256":proof},
                {"module":"Trusted","role":"model","sourceSha256":digest("trusted")},
                {"module":"Expected","role":"expected","sourceSha256":digest("expected")},
                {"module":"Captured","role":"capture","sourceSha256":digest("program")},
                {"module":"Anneal.Helper","role":"proof","sourceSha256":digest("helper")}
            ]
        });
        (pkg, r)
    }

    #[test]
    fn only_a_complete_set_of_matching_audits_upgrades_a_multi_function_report() {
        use super::super::{Layout, Sources, emit_native_all, jobs::verify_with};
        let (_, base) = sample(false);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/lib.rt"),
            "#![total]
            fn one(n: u8) -> u8 ensures { result ≡ n } { n }
            fn two(n: u8) -> u8 ensures { result ≡ n } { n }",
        )
        .unwrap();
        let mut pkg = emit_native_all(dir.path(), "echo_audit").unwrap();
        let sources = Sources::new(pkg.report().crate_target.as_ref().unwrap()).unwrap();
        let records = ["one", "two"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                let layout = Layout::new(Some(i));
                let mut r = base.clone();
                let spec = digest(pkg.file(&layout.spec).unwrap());
                let manifest = digest(format!(
                    "{:#}",
                    json!({"sources":{"Spec":spec},"specification":"Spec.specs"})
                ));
                r["scope"]["roots"][0] = json!(name);
                r["selected"][0]["path"] = json!(name);
                r["sources"][0]["sha256"] = json!(digest(pkg.file("src/lib.rs").unwrap()));
                let request = request_hash(
                    "echo_audit",
                    &sources,
                    r["scope"].clone(),
                    "x86_64-unknown-linux-gnu",
                    &layout.root,
                )
                .unwrap();
                r["request_sha256"] = json!(request);
                r["audit"]["bindings"]["requestSha256"] = json!(request);
                r["specification_manifest_sha256"] = json!(manifest);
                r["audit"]["bindings"]["specificationManifestSha256"] = json!(manifest);
                r["audit"]["moduleIdentities"]["Spec"]["sourceSha256"] = json!(spec);
                r["audit"]["sources"][0]["sourceSha256"] = json!(spec);
                r.to_string().into_bytes()
            })
            .collect::<Vec<_>>();
        let mut calls = 0;
        let error = verify_with(&mut pkg, |_, _| {
            calls += 1;
            Ok(records[0].clone())
        })
        .unwrap_err();
        assert_eq!(calls, 2);
        assert!(error.message.contains("two"));
        let formal = pkg.report().formal.as_ref().unwrap();
        assert_eq!(formal.status, "proof_generated_unverified");
        assert!(
            formal
                .selected_units
                .iter()
                .all(|job| job.unit.audit.is_none())
        );
        let mut bad_root: Value = serde_json::from_slice(&records[1]).unwrap();
        let request = request_hash(
            "echo_audit",
            &Sources::new(pkg.report().crate_target.as_ref().unwrap()).unwrap(),
            bad_root["scope"].clone(),
            "x86_64-unknown-linux-gnu",
            "anneal_0001",
        )
        .unwrap();
        bad_root["request_sha256"] = json!(request);
        bad_root["audit"]["bindings"]["requestSha256"] = json!(request);
        assert!(check_at(bad_root.to_string().as_bytes(), &pkg, &Layout::new(Some(1))).is_err());
        verify_with(&mut pkg, |_, layout| {
            Ok(records[layout.index.unwrap()].clone())
        })
        .unwrap();
        let formal = pkg.report().formal.as_ref().unwrap();
        assert_eq!(formal.status, "selected_units_verified");
        for (i, job) in formal.selected_units.iter().enumerate() {
            assert_eq!(
                job.unit.audit.as_ref().unwrap().receipt_sha256,
                digest(&records[i])
            );
        }
        assert!(verify_with(&mut pkg, |_, _| panic!("reused a verified report")).is_err());
    }

    #[test]
    fn binds_all_modules_in_capture_order_even_when_the_selected_body_is_unchanged() {
        let (_, mut record) = sample(false);
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("a")).unwrap();
        std::fs::write(
            src.join("lib.rt"),
            "pub mod z; pub mod a;
             #[total] pub fn echo_byte(b: u8) -> u8 ensures { result ≡ b } { b }",
        )
        .unwrap();
        std::fs::write(src.join("a.rt"), "pub mod b;").unwrap();
        std::fs::write(src.join("a/b.rt"), "pub fn sibling() -> u8 { 4 }").unwrap();
        std::fs::write(src.join("z.rt"), "pub fn last() {}").unwrap();
        let mut pkg = super::super::emit_native(dir.path(), "echo_audit", "echo_byte").unwrap();
        let files = ["src/a/b.rs", "src/a.rs", "src/lib.rs", "src/z.rs"];
        let hash = "40ed26aed8d0ffa919e66eb70e1838aa8952647c9c608fa77fd9ab68506fec3c";
        record["request_sha256"] = json!(hash);
        record["audit"]["bindings"]["requestSha256"] = json!(hash);
        record["configuration"]["declared_source_files"] = json!(files);
        record["sources"] =
            json!(files.map(|p| json!({"relative_path":p,"sha256":digest(pkg.file(p).unwrap())})));
        let bytes = record.to_string();
        check(bytes.as_bytes(), &pkg).unwrap();
        for (path, changed) in [
            ("/sources/0/sha256", json!(digest("other"))),
            ("/sources/1/relative_path", json!("src/z.rs")),
            ("/sources", json!([record["sources"][2]])),
            (
                "/configuration/declared_source_files",
                json!(["src/lib.rs"]),
            ),
        ] {
            let mut corrupted = record.clone();
            *corrupted.pointer_mut(path).unwrap() = changed;
            assert!(
                check(corrupted.to_string().as_bytes(), &pkg).is_err(),
                "{path}"
            );
        }
        pkg.add("src/a/b.rs", "pub fn sibling() -> u8 { 5 }".into());
        assert!(check(bytes.as_bytes(), &pkg).is_err());
    }

    #[test]
    fn checks_both_profiles_and_reports_only_portable_evidence() {
        for loop_body in [false, true] {
            let (pkg, mut r) = sample(loop_body);
            let bytes = serde_json::to_vec(&r).unwrap();
            let Validated {
                audit,
                proof_ndjson_sha256,
            } = validate(&bytes, &pkg, &super::super::Layout::new(None), None).unwrap();
            assert_eq!(proof_ndjson_sha256, digest("ndjson"));
            assert_ne!(audit.proof_sha256, proof_ndjson_sha256);
            assert_eq!(audit.total_ms, Some(123));
            assert_eq!(audit.receipt_sha256, digest(&bytes));
            let report = serde_json::to_string(&audit).unwrap();
            assert!(!report.contains("runner-only"));
            assert!(!report.contains(&proof_ndjson_sha256));
            r.as_object_mut().unwrap().remove("timing_ms");
            r["elaboration_sandbox"] = json!("linux_bwrap");
            assert!(
                check(r.to_string().as_bytes(), &pkg)
                    .unwrap()
                    .total_ms
                    .is_none()
            );
            r["audit"]["canonicalRoot"] = json!("Trusted.MirSemantics.CrateTheorem");
            assert!(check(r.to_string().as_bytes(), &pkg).is_err());
        }
    }

    #[test]
    fn rejects_downgrades_mismatches_and_ambiguous_evidence() {
        let (pkg, r) = sample(false);
        for (path, changed) in [
            ("/schema_version", json!(2)),
            ("/status", json!("proof_failed")),
            ("/elaboration_sandbox", json!("off")),
            ("/taint_reasons", json!(["taint"])),
            ("/spec_warnings", json!(["warning"])),
            ("/timing_ms/total", json!(-1)),
            ("/scope/roots", json!(["other"])),
            ("/selected/0/path", json!("other")),
            ("/selected/0/body_index", json!(1)),
            ("/configuration/overflow_checks", json!(true)),
            ("/sources/0/sha256", json!(digest("other"))),
            ("/sources/0/relative_path", json!("src/main.rs")),
            ("/specification_manifest_version", json!(1)),
            ("/audit/theorem", json!("Proof.other")),
            ("/audit/axioms", json!(["propext", "extra"])),
            ("/audit/specWarnings", json!(["warning"])),
            ("/audit/exactType", json!(false)),
            ("/audit/replay", json!(false)),
            ("/audit/proofNdjsonSha256", Value::Null),
            ("/audit/proofNdjsonSha256", json!("A".repeat(64))),
            ("/audit/proofNdjsonSha256", json!("b".repeat(63))),
            ("/audit/proofNdjsonSha256", json!("g".repeat(64))),
            ("/audit/replayedDeclarations", json!(0)),
            ("/audit/sorryDeclarations", json!(["hole"])),
            ("/audit/kernelsPassed", json!([])),
            ("/audit/sources/0/role", json!("proof")),
            ("/audit/sources/1/sourceSha256", json!(digest("other"))),
            ("/audit/sources/5/module", json!("Proof")),
            ("/audit/moduleIdentities/Spec/sourceSha256", Value::Null),
            ("/audit/bindings/captureSha256", json!(digest("other"))),
            ("/model_manifest_sha256", json!(digest("other"))),
        ] {
            let mut bad = r.clone();
            *bad.pointer_mut(path).unwrap() = changed;
            assert!(check(bad.to_string().as_bytes(), &pkg).is_err(), "{path}");
        }
        let ambiguous = r.to_string().replace(
            "\"exactType\":true",
            "\"exactType\":false,\"exactType\":true",
        );
        assert!(check(ambiguous.as_bytes(), &pkg).is_err());
        for (field, binding, replacement) in [
            ("request_sha256", "requestSha256", digest("other request")),
            (
                "specification_manifest_sha256",
                "specificationManifestSha256",
                digest("other declaration"),
            ),
            ("capture_sha256", "captureSha256", "A".repeat(64)),
            (
                "model_manifest_sha256",
                "modelManifestSha256",
                "a".repeat(63),
            ),
        ] {
            let mut bad = r.clone();
            bad[field] = json!(replacement);
            bad["audit"]["bindings"][binding] = json!(replacement);
            assert!(check(bad.to_string().as_bytes(), &pkg).is_err(), "{field}");
        }
    }

    #[test]
    fn rejects_changes_to_each_input_independently() {
        let (mut pkg, r) = sample(false);
        let receipt = r.to_string();
        for path in [
            "request.json",
            "src/lib.rs",
            "anneal/Spec.lean",
            "anneal/Proof.lean",
        ] {
            let original = pkg.file(path).unwrap().to_owned();
            pkg.add(path, format!("{original}\n"));
            assert!(check(receipt.as_bytes(), &pkg).is_err(), "{path}");
            pkg.add(path, original);
        }
    }
}
