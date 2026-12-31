use std::fs;

use super::*;

const REQUEST: &str = r#"{
    "schema_version": 1,
    "compilation": {"source_root": ".", "crate_root": "src/lib.rs", "crate_name": "demo", "source_files": ["src/lib.rs"], "edition": "2021", "target": "x86_64-unknown-linux-gnu"},
    "scope": {"kind": "selected_unit", "roots": ["selected"]},
    "proof": {"source_root": ".", "sources": [
        {"module": "Spec", "path": "Spec.lean", "role": "specification"},
        {"module": "Helper.Data", "path": "Helper/Data.lean", "role": "proof"},
        {"module": "Proof", "path": "Proof.lean", "role": "proof"}
    ]}
}
"#;
const PROOF: &str = "module\nprelude\npublic import Expected\nimport Helper.Data\nnamespace Proof\nprivate theorem aux : True := by trivial\npublic theorem verify : Expected.claim := by\n  exact aux\nend Proof\n";

fn fixture(dir: &Path) -> BTreeMap<String, String> {
    fs::create_dir(dir.join("Helper")).unwrap();
    let files = BTreeMap::from([
        ("request.json".into(), REQUEST.into()),
        ("Spec.lean".into(), "def specs := True\r\n".into()),
        (
            "Helper/Data.lean".into(),
            "/- /- sorry -/ -/\nexample : True := by trivial".into(),
        ),
        ("Proof.lean".into(), PROOF.into()),
    ]);
    for (name, text) in &files {
        fs::write(dir.join(name), text).unwrap();
    }
    files
}

#[test]
fn captures_only_validated_inputs_and_keeps_v1_independent_of_rust() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut files = fixture(dir);
    fs::write(dir.join("cache.lean"), "sorry").unwrap();
    fs::write(dir.join("unrelated.rs"), "ignored").unwrap();
    let first = read(dir, "selected").unwrap();
    assert_eq!(first.originals, files);
    assert_eq!(first.crate_name, "demo");
    assert_eq!(first.crate_root, "src/lib.rs");
    assert_eq!(first.edition, "2021");
    assert!(first.rust_source.is_none());
    fs::create_dir(dir.join("src")).unwrap();
    let rust = "fn selected() {}\r\n";
    fs::write(dir.join("src/lib.rs"), rust).unwrap();
    files.insert("src/lib.rs".into(), rust.into());
    let captured = read(dir, "selected").unwrap();
    let bytes = files.values().map(String::len).sum::<usize>();
    assert!(read_limited(dir, "selected", bytes).is_ok());
    assert!(read_limited(dir, "selected", bytes - 1).is_err());
    fs::write(dir.join("Helper/Data.lean"), "example : True := by sorry").unwrap();
    assert!(read(dir, "selected").is_err());
    assert_eq!(captured.originals, files);
    assert_eq!(first.proof_sha256, captured.proof_sha256);
    assert_eq!(captured.rust_source.as_deref(), Some(rust));
}

#[test]
fn rejects_spoofed_duplicate_and_incomplete_verification_claims() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fixture(dir);
    let claim = "public theorem verify : Expected.claim := by\n  exact aux";
    for bad in [
        format!("-- {claim}"),
        format!("/- {claim} -/"),
        format!("def msg := \"{claim}\""),
        format!("def «{claim}» := True"),
        format!("{claim}\n{claim}"),
        format!("{claim}\nlemma verify : True := by trivial"),
        claim.replace("by\n  exact aux", ""),
        claim.replace("exact aux", "/- TODO -/"),
        claim.replace("exact aux", "exact"),
        claim.replace("exact aux", "exact _"),
        claim.replace("exact aux", "exact (aux"),
        claim.replace("exact aux", "exact ()"),
        claim.replace("exact aux", "Lean.admit"),
        claim.replace("exact aux", "exact _root_.sorryAx _ false"),
        claim.replace("exact aux", "sorry?"),
    ] {
        fs::write(dir.join("Proof.lean"), PROOF.replace(claim, &bad)).unwrap();
        assert!(read(dir, "selected").is_err(), "accepted {bad}");
    }
    for bad in [
        PROOF.replace("end Proof", "end Other"),
        PROOF.replace("import Expected", "/- import Expected -/"),
    ] {
        fs::write(dir.join("Proof.lean"), bad).unwrap();
        assert!(read(dir, "selected").is_err());
    }
}

#[test]
fn rejects_aliases_even_for_an_absent_compilation_source() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fixture(dir);
    for name in [
        "../bad.rs",
        "/abs.rs",
        ".git/a.rs",
        "NUL.rs",
        "x./a.rs",
        "helper/file.rs",
        "proof.lean/file.rs",
        "x//file.rs",
    ] {
        fs::write(
            dir.join("request.json"),
            REQUEST.replace("src/lib.rs", name),
        )
        .unwrap();
        assert!(read(dir, "selected").is_err(), "accepted {name}");
    }
    for pair in [
        ["A.lean", "A.lean"],
        ["A.lean", "a.lean"],
        ["A/F.lean", "a/G.lean"],
    ] {
        assert!(input::validate_set(pair.into_iter()).is_err());
    }
}

#[test]
fn rejects_binary_and_oversized_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fixture(dir);
    let path = dir.join("Spec.lean");
    for bytes in [b"def x := True -- \0".as_slice(), &[0xff]] {
        fs::write(&path, bytes).unwrap();
        assert!(read(dir, "selected").is_err());
    }
    fs::File::create(path)
        .unwrap()
        .set_len(8 * 1024 * 1024 + 1)
        .unwrap();
    assert!(read(dir, "selected").is_err());
}

#[cfg(unix)]
#[test]
fn refuses_directory_links_including_missing_optional_sources() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fixture(dir);
    symlink("Helper", dir.join("src")).unwrap();
    assert!(read(dir, "selected").is_err());
    symlink(dir, dir.join("linked")).unwrap();
    assert!(read_file(&dir.join("linked"), "request.json").is_err());
}
