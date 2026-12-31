//! Translate a restricted, source-authored Anneal v2 contract to Rattle.

mod bundle;
mod equivalence;
pub(crate) use equivalence::generate as generate_equivalence;
mod fold;
mod inverse;
mod lean;
mod native;
pub use native::{
    ArchiveMatch, LeanRecheck, LeanReplay, LeanToolchain, NativeAudit, NativeToolchain, ProofJob,
    SelectedUnit, compare_native, emit_native, emit_native_all, recheck_native, replay_native,
    verify_native, verify_native_all,
};
mod transport;
pub(crate) use bundle::{open, read_file, validate_set};
pub use transport::{Export, FormalEvidence, project_rattle};

use std::path::Path;

use syn::{FnArg, ItemFn, Pat, ReturnType, Type};

use crate::{Diagnostic, Result};

#[derive(Debug)]
pub struct Contract {
    pub crate_root: String,
    pub crate_name: String,
    pub edition: String,
    pub(crate) rust_source: Option<String>,
    pub(crate) originals: std::collections::BTreeMap<String, String>,
    pub logic: Logic,
    pub ensures: String,
    pub specs: String,
    pub invariants: Option<String>,
    pub tactic: String,
    pub spec_sha256: String,
    pub proof_sha256: String,
    pub obligations: Vec<String>,
}

fn reject(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("ANN001", message)
}

#[derive(Debug, serde::Serialize)]
enum Domain {
    Scalars(Vec<String>),
    Bytes(String),
}

/// The executable relation and the conditions under which it is meaningful.
/// A report records syntax accepted by this bridge, never a proof verdict.
#[derive(Debug, serde::Serialize)]
pub struct Logic {
    pub root: String,
    pub target: &'static str,
    pub entry_body: u32,
    domain: Domain,
    pub result: &'static str,
    relation: lean::Relation,
    pub query: &'static str,
    pub memory: &'static str,
    pub source_obligations: [&'static str; 3],
    pub projected: [&'static str; 2],
    pub requires_anneal: [&'static str; 3],
}

impl Logic {
    fn new(root: String, domain: Domain, relation: lean::Relation) -> Self {
        let (query, memory) = match &domain {
            Domain::Scalars(_) => ("all_bitvec8_tuples", "empty_caller_allocations"),
            Domain::Bytes(_) => ("valid_entry_args_v2", "unchanged_caller_memory"),
        };
        Self {
            root,
            target: "x86_64-unknown-linux-gnu",
            entry_body: 0,
            domain,
            result: "Option<usize>",
            relation,
            query,
            memory,
            source_obligations: [
                "SatisfiesPostV2",
                "not DivergesV2",
                "exists BehaviorV2 with post",
            ],
            projected: ["totality", "normal_return_relation"],
            requires_anneal: [
                "compilation_and_mir",
                "caller_memory_and_provenance",
                "proof_replay",
            ],
        }
    }
}

fn path_type(ty: &Type, name: &str) -> bool {
    matches!(ty, Type::Path(path) if path.qself.is_none() && path.path.is_ident(name))
}

fn safe_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(first) if first.is_ascii_alphabetic())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn domain(function: &ItemFn) -> Result<Domain> {
    let ReturnType::Type(_, output) = &function.sig.output else {
        return Err(reject("the Anneal bridge requires an Option<usize> result"));
    };
    let Type::Path(output) = output.as_ref() else {
        return Err(reject("the Anneal bridge requires an Option<usize> result"));
    };
    let valid_output = output.qself.is_none()
        && output.path.leading_colon.is_none()
        && output.path.segments.len() == 1
        && output.path.segments.first().is_some_and(|segment| {
            segment.ident == "Option"
                && matches!(&segment.arguments, syn::PathArguments::AngleBracketed(args)
                    if args.args.len() == 1 && matches!(args.args.first(), Some(syn::GenericArgument::Type(inner)) if path_type(inner, "usize")))
        });
    if !valid_output || function.sig.variadic.is_some() || !function.sig.generics.params.is_empty()
    {
        return Err(reject(
            "the Anneal bridge requires a concrete function returning Option<usize>",
        ));
    }

    let mut scalars = Vec::new();
    for input in &function.sig.inputs {
        let FnArg::Typed(input) = input else {
            return Err(reject(
                "the Anneal bridge requires named function arguments",
            ));
        };
        let Pat::Ident(pattern) = input.pat.as_ref() else {
            return Err(reject(
                "the Anneal bridge requires named function arguments",
            ));
        };
        let name = pattern.ident.to_string();
        if pattern.by_ref.is_some()
            || pattern.subpat.is_some()
            || !safe_identifier(&name)
            || matches!(name.as_str(), "specs" | "result")
            || scalars.contains(&name)
        {
            return Err(reject("unsupported Anneal argument binding"));
        }
        if path_type(&input.ty, "u8") {
            scalars.push(name);
        } else if function.sig.inputs.len() == 1
            && matches!(input.ty.as_ref(), Type::Reference(reference)
                if reference.mutability.is_none() && reference.lifetime.is_none()
                    && matches!(reference.elem.as_ref(), Type::Slice(slice) if path_type(&slice.elem, "u8")))
        {
            return Ok(Domain::Bytes(name));
        } else {
            return Err(reject(
                "supported Anneal arguments are u8 scalars or one &[u8]",
            ));
        }
    }
    if scalars.is_empty() {
        return Err(reject("empty Anneal input domain"));
    }
    Ok(Domain::Scalars(scalars))
}

// The syntax-only domain check assumes the standard Option and primitive
// types. A local alias, import or item can silently change their meanings.
pub(crate) fn check_types(source: &str) -> Result<()> {
    for item in &crate::forward::parse(source)?.items {
        if crate::forward::defined_names(item)
            .iter()
            .any(|name| matches!(name.as_str(), "u8" | "usize" | "Option" | "specs"))
        {
            return Err(reject(
                "a retained binding shadows a contract type or the specs module",
            ));
        }
    }
    Ok(())
}

fn postcondition(domain: &Domain) -> String {
    let arguments = match domain {
        Domain::Scalars(names) => names.join(" "),
        Domain::Bytes(bytes) => format!("{bytes}.now"),
    };
    format!("specs.post {arguments} result")
}

impl Logic {
    pub(crate) fn ensures(&self) -> String {
        postcondition(&self.domain)
    }
}

/// Bind an Anneal request's selected root and parse its declared specification.
/// The result is a candidate for independent checking by Rattle.
pub fn translate(directory: &Path, function: &ItemFn, crate_name: &str) -> Result<Contract> {
    let name = function.sig.ident.to_string();
    if !safe_identifier(&name) || !safe_identifier(crate_name) {
        return Err(reject("unsupported Rattle proof module identifier"));
    }
    let domain = domain(function)?;
    let bundle = bundle::read(directory, &name)?;
    let relation = lean::read(&bundle.spec, &domain)?;
    let ensures = postcondition(&domain);
    let (invariants, tactic) = match &domain {
        Domain::Scalars(_) => (None, "auto"),
        Domain::Bytes(bytes) => (
            fold::invariants(function, crate_name, bytes)?,
            "with_elements",
        ),
    };
    let mut obligations = vec![
        "Anneal request and authored sources were inspected and hashed. The converter does not replay the Anneal theorem or authenticate a verifier receipt.".into(),
        "The request's selected name and supported argument and result types were checked. Running Anneal is required to bind its theorem to the Rust compilation and captured MIR.".into(),
        "Check the generated total function and postcondition independently with Rattle on the 64-bit target.".into(),
    ];
    if matches!(domain, Domain::Bytes(_)) {
        obligations.push("The Rattle contract projects slice length and bytes. Anneal's caller-memory and allocation provenance clauses are outside the projection.".into());
    }
    if invariants.is_some() {
        obligations.push("The loop invariant and decreasing measure were derived from the Rust fold as target-side proof obligations.".into());
    }
    let specs = relation.render(&domain);
    Ok(Contract {
        crate_root: bundle.crate_root,
        crate_name: bundle.crate_name,
        edition: bundle.edition,
        logic: Logic::new(name, domain, relation),
        originals: bundle.originals,
        rust_source: bundle.rust_source,
        ensures,
        specs,
        invariants,
        tactic: tactic.into(),
        spec_sha256: bundle.spec_sha256,
        proof_sha256: bundle.proof_sha256,
        obligations,
    })
}
