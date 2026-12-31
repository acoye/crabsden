mod claim;
mod input;
#[cfg(test)]
mod tests;
pub(crate) use input::{open, optional_file, read_file, validate_set};
use std::{collections::BTreeMap, path::Path};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{lean, reject};
use crate::Result;

const MAX_SOURCES: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema_version: u32,
    compilation: Compilation,
    scope: Scope,
    proof: Proof,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compilation {
    source_root: String,
    crate_root: String,
    crate_name: String,
    source_files: Vec<String>,
    edition: String,
    target: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    kind: String,
    roots: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    source_root: String,
    sources: Vec<Source>,
    #[serde(default = "default_spec")]
    specification: String,
    #[serde(default = "default_theorem")]
    theorem: String,
}

fn default_spec() -> String {
    "Spec.specs".into()
}
fn default_theorem() -> String {
    "Proof.verify".into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    module: String,
    path: String,
    role: Role,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Role {
    Specification,
    Proof,
}

pub(super) struct Bundle {
    pub(crate) originals: BTreeMap<String, String>,
    pub(crate) crate_root: String,
    pub(crate) crate_name: String,
    pub(crate) edition: String,
    pub rust_source: Option<String>,
    pub spec: String,
    pub spec_sha256: String,
    pub proof_sha256: String,
}

fn frame(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
}

pub(super) fn read(directory: &Path, selected: &str) -> Result<Bundle> {
    read_limited(directory, selected, input::MAX_TOTAL_BYTES)
}

fn read_limited(directory: &Path, selected: &str, mut remaining: usize) -> Result<Bundle> {
    let input = read_file(directory, "request.json")?;
    let request: Request = serde_json::from_str(&input)
        .map_err(|error| reject(format!("unsupported Anneal request: {error}")))?;
    let compilation = &request.compilation;
    if request.schema_version != 1
        || request.scope.kind != "selected_unit"
        || request.scope.roots != [selected]
        || compilation.target != "x86_64-unknown-linux-gnu"
        || compilation.source_root != "."
        || request.proof.source_root != "."
        || compilation.source_files != [compilation.crate_root.as_str()]
        || !compilation.crate_root.ends_with(".rs")
        || !super::safe_identifier(&compilation.crate_name)
        || !matches!(compilation.edition.as_str(), "2021" | "2024")
        || request.proof.specification != "Spec.specs"
        || request.proof.theorem != "Proof.verify"
        || request.proof.sources.len() > MAX_SOURCES
    {
        return Err(reject(
            "expected an Anneal schema 1 single-function, single-source x86-64 request for Spec.specs and Proof.verify",
        ));
    }

    input::validate_set(
        ["request.json", &compilation.crate_root].into_iter().chain(
            request
                .proof
                .sources
                .iter()
                .map(|source| source.path.as_str()),
        ),
    )?;
    let mut spec = None;
    let mut theorem = false;
    let mut digest = Sha256::new();
    // This v1 domain label is part of the proof fingerprint. Keep its exact bytes.
    frame(&mut digest, b"rust-rattle anneal input bundle v1");
    frame(&mut digest, input.as_bytes());
    let mut originals = BTreeMap::new();
    let mut capture = |path, text: String| -> Result<()> {
        remaining = remaining
            .checked_sub(text.len())
            .ok_or_else(|| reject("Anneal bundle exceeds total input size limit"))?;
        originals.insert(path, text);
        Ok(())
    };
    capture("request.json".to_owned(), input)?;
    for source in request.proof.sources {
        if !source.module.split('.').all(super::safe_identifier)
            || source.module.eq_ignore_ascii_case("Expected")
            || source.path != format!("{}.lean", source.module.replace('.', "/"))
        {
            return Err(reject("invalid or duplicate Anneal source declaration"));
        }
        let contents = read_file(directory, &source.path)?;
        let tokens = lean::tokenize(&contents)?;
        claim::check(&tokens, &source.module)?;
        frame(&mut digest, source.path.as_bytes());
        frame(&mut digest, contents.as_bytes());
        if source.role == Role::Specification {
            if source.module != "Spec" || spec.is_some() {
                return Err(reject(
                    "the bridge accepts one specification module named Spec",
                ));
            }
            spec = Some(contents.clone());
        } else if source.module == "Proof" {
            theorem = true;
        }
        capture(source.path, contents)?;
    }
    let spec = spec.ok_or_else(|| reject("missing Anneal specification module"))?;
    if !theorem {
        return Err(reject(
            "missing expected Proof.verify claim in the Anneal source bundle",
        ));
    }
    let rust_source = optional_file(directory, &compilation.crate_root)?;
    if let Some(text) = &rust_source {
        capture(compilation.crate_root.clone(), text.clone())?;
    }
    Ok(Bundle {
        originals,
        crate_root: request.compilation.crate_root,
        crate_name: request.compilation.crate_name,
        edition: request.compilation.edition,
        rust_source,
        spec_sha256: format!("{:x}", Sha256::digest(spec.as_bytes())),
        proof_sha256: format!("{:x}", digest.finalize()),
        spec,
    })
}
