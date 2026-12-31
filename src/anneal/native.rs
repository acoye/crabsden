//! Compile a native Rattle target and synthesize a proof over the emitted
//! Rust crate. The contract, executable shape and selected MIR identity are
//! checked independently. Only a fresh Anneal run can certify the result.
mod archive;
mod arithmetic;
mod jobs;
mod natural;
mod parse;
use jobs::Layout;
pub use jobs::ProofJob;
mod receipt;
mod recheck;
mod runner;

pub use receipt::{
    ArchiveMatch, Audit as NativeAudit, LeanRecheck, LeanReplay, compare_native, recheck_native,
    replay_native,
};
pub use recheck::LeanToolchain;
pub use runner::Toolchain as NativeToolchain;

use super::{Export, reject};
use crate::{
    Result, crate_target,
    package::{Package, digest},
};
use parse::Contract;
use serde::Serialize;
use serde_json::json;
use std::path::Path;
use syn::{Block, FnArg, Pat, parse_quote};

#[derive(Debug, Serialize)]
pub struct SelectedUnit {
    pub rattle_function: String,
    pub rust_function: String,
    pub postcondition: &'static str,
    /// Half-open range from the selected Rattle precondition, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byte_interval: Option<std::ops::Range<u16>>,
    pub mir_profile: u8,
    pub target: &'static str,
    /// Only present after a fresh verifier invocation and receipt checks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit: Option<NativeAudit>,
}

/// Generate a selected-unit request, specification and proof for a supported
/// native function. The report names the required MIR profile.
/// Like [crate_target::preserve_rattle], this retains private source material.
/// The caller must run the full Anneal verifier on the published request.
pub fn emit_native(input: &Path, name: &str, function: &str) -> Result<Package> {
    native(input, name, Some(function), None)
}

/// Translate and verify a single native function with a trusted Linux
/// toolchain. This API never accepts an external receipt or a partially
/// verified package. The archived sources remain private.
pub fn verify_native(
    input: &Path,
    name: &str,
    function: &str,
    tools: &NativeToolchain,
) -> Result<Package> {
    native(input, name, Some(function), Some(tools))
}

/// Generate a separate selected-unit proof for every native free function in
/// one immutable crate projection. One unsupported function rejects the set.
pub fn emit_native_all(input: &Path, name: &str) -> Result<Package> {
    native(input, name, None, None)
}

/// Require a fresh, audited result for every free function. The combined
/// results make no claim about linking, process startup or composition.
pub fn verify_native_all(input: &Path, name: &str, tools: &NativeToolchain) -> Result<Package> {
    native(input, name, None, Some(tools))
}

fn native(
    input: &Path,
    name: &str,
    function: Option<&str>,
    tools: Option<&NativeToolchain>,
) -> Result<Package> {
    if !input
        .symlink_metadata()
        .map_err(crate::package::io)?
        .is_dir()
    {
        return Err(reject(
            "native proofs require an explicit Rattle package directory",
        ));
    }
    // Use the very same bytes that passed the projection and compiler gates.
    // In particular, never reopen a possibly changed AnTT file by pathname.
    let mut pkg = crate_target::preserve_rattle(input, name, None)?;
    let target = pkg.report.crate_target.as_ref().expect("crate projection");
    Sources::new(target)?;
    let plan = parse::plan(&pkg, target, function).map_err(reject)?;
    let all = function.is_none();
    let mut budget = 32 * 1024 * 1024;
    for (index, (function, contract)) in plan.into_iter().enumerate() {
        generate(
            &mut pkg,
            &function,
            contract,
            &Layout::new(all.then_some(index)),
            &mut budget,
        )?;
    }
    let instruction = if let Some(tools) = tools {
        jobs::verify(&mut pkg, tools)?;
        "Review Anneal's experimental MIR model and the verifier toolchain."
    } else if all {
        "Run cargo-anneal verify separately on every request listed in formal.selected_units."
    } else {
        "Run cargo-anneal verify on request.json."
    };
    let scope = if all {
        "Each request selects one native free function independently. Composition across requests and any process exit adapter are outside these claims.".to_owned()
    } else {
        let root = &pkg
            .report
            .formal
            .as_ref()
            .unwrap()
            .selected_unit
            .as_ref()
            .unwrap()
            .rust_function;
        format!(
            "Only {root} is selected. Functions outside its call graph and any process exit adapter are outside the claim."
        )
    };
    pkg.report
        .obligations
        .push(format!("{instruction} {scope}"));
    Ok(pkg)
}

fn generate(
    pkg: &mut Package,
    function: &str,
    contract: Contract,
    layout: &Layout,
    remaining: &mut usize,
) -> Result<()> {
    let target = pkg.report.crate_target.as_ref().expect("crate projection");
    let sources = Sources::new(target)?;
    let root = if target.binary && function == "main" {
        "__rr_entry"
    } else {
        function
    };
    let (postcondition, mir_profile, spec, proof) = match contract {
        Contract::ByteToChar | Contract::CharBound => {
            let (label, values) = match contract {
                Contract::ByteToChar => {
                    ("byte_to_char", include_str!("native/character/Cast.lean"))
                }
                _ => (
                    "unicode_scalar_bound",
                    include_str!("native/character/Bound.lean"),
                ),
            };
            (
                label,
                1,
                include_str!("native/character/Spec.lean").replace("-- INCLUDE Values\n", values),
                include_str!("native/character/Proof.lean"),
            )
        }
        Contract::GuardedSecond | Contract::GuardedCall(_) => {
            let (label, body) = if let Contract::GuardedCall(helper) = &contract {
                let callee = root.rsplit_once("::").map_or_else(
                    || helper.clone(),
                    |(module, _)| format!("{module}::{helper}"),
                );
                (
                    "guarded_call_bool",
                    include_str!("native/boolean/Call.lean").replace("__CALLEE__", &callee),
                )
            } else {
                pkg.report.obligations.push(format!(
                    "Callers of {root} must pass true as the first Boolean argument."
                ));
                (
                    "guarded_second_bool",
                    include_str!("native/boolean/Second.lean").to_owned(),
                )
            };
            (
                label,
                1,
                include_str!("native/boolean/Spec.lean").replace("-- INCLUDE Contract\n", &body),
                include_str!("native/boolean/Proof.lean"),
            )
        }
        Contract::Natural(ref n) => (
            n.label(),
            1,
            n.spec(root),
            include_str!("native/natural/Proof.lean"),
        ),
        Contract::Arithmetic(a) => (
            a.label(),
            1,
            a.render(include_str!("native/arithmetic/Spec.lean")),
            include_str!("native/arithmetic/Proof.lean"),
        ),
        Contract::EvenHalf => {
            pkg.report.obligations.push(format!(
                "Callers of {root} must pass an even byte. The Rust signature cannot enforce input % 2 = 0. Only even inputs satisfy the doubling postcondition."
            ));
            (
                "even_half_u8",
                1,
                include_str!("native/half/Spec.lean").to_owned(),
                include_str!("native/half/Proof.lean"),
            )
        }
        Contract::Constant(value) => (
            "constant_u8",
            1,
            include_str!("native/constant/Spec.lean").replace("__VALUE__", &value.to_string()),
            include_str!("native/constant/Proof.lean"),
        ),
        Contract::Identity => (
            "identity_u8",
            1,
            include_str!("native/identity/Spec.lean").to_owned(),
            include_str!("native/identity/Proof.lean"),
        ),
        Contract::GhostEquality => {
            pkg.report.obligations.push(format!(
                "Callers of {root} must supply a logical natural number equal to the unsigned usize input. This precondition is erased from the Rust signature."
            ));
            (
                "ghost_equality_usize",
                1,
                include_str!("native/identity/Equality.lean").to_owned(),
                include_str!("native/identity/Proof.lean"),
            )
        }
        Contract::PredicateTransport => (
            "predicate_transport_u8",
            1,
            include_str!("native/predicate_transport/Spec.lean").to_owned(),
            include_str!("native/predicate_transport/Proof.lean"),
        ),
        Contract::PredicateCall(ref helper) => {
            let callee = root.rsplit_once("::").map_or_else(
                || helper.clone(),
                |(module, _)| format!("{module}::{helper}"),
            );
            (
                "predicate_call_u8",
                1,
                include_str!("native/predicate_call/Spec.lean").replace("__CALLEE__", &callee),
                include_str!("native/predicate_call/Proof.lean"),
            )
        }
        Contract::Countdown => (
            "countdown_u8",
            1,
            include_str!("native/countdown/Spec.lean").to_owned(),
            include_str!("native/countdown/Proof.lean"),
        ),
        Contract::Maximum => (
            "maximum_u8",
            1,
            include_str!("native/maximum/Spec.lean").to_owned(),
            include_str!("native/maximum/Proof.lean"),
        ),
        Contract::Double => (
            "double_u8_to_u16",
            2,
            include_str!("native/double/Spec.lean").to_owned(),
            include_str!("native/double/Proof.lean"),
        ),
    };
    // The root occurs first. Never rewrite a marker-like substring inside
    // the validated callee path. No expressions or tactics are interpolated.
    let spec = spec.replacen("__ROOT__", root, 1);
    let request = request(&pkg.report.name, &sources, root, &layout.root);
    let formal = pkg
        .report
        .formal
        .as_mut()
        .expect("retained Rattle material");
    formal.mode = Export::EmitAnneal;
    formal.status = "proof_generated_unverified";
    if matches!(
        contract,
        Contract::Natural(parse::Natural::Copy | parse::Natural::Relay { .. })
    ) {
        pkg.report.obligations.push(format!(
            "Callers of {root} must supply a logical natural number strictly greater than the input byte. This precondition is erased from the Rust signature."
        ));
    }
    let byte_interval = if let Contract::Arithmetic(a) = contract {
        let interval = a.interval();
        pkg.report.obligations.push(format!(
            "Callers of {root} must satisfy {} ≤ input < {}. Checked Rust arithmetic can panic outside the original precondition.",
            interval.start, interval.end
        ));
        Some(interval)
    } else {
        None
    };
    let unit = SelectedUnit {
        rattle_function: function.to_owned(),
        rust_function: root.to_owned(),
        postcondition,
        byte_interval,
        mir_profile,
        target: "x86_64-unknown-linux-gnu",
        audit: None,
    };
    if layout.index.is_some() {
        formal.selected_units.push(ProofJob {
            unit,
            request: layout.request.clone(),
            proof_root: layout.root.clone(),
            spec_sha256: digest(&spec),
        });
    } else {
        formal.spec_sha256 = Some(digest(&spec));
        formal.selected_unit = Some(unit);
    }
    // Keep requests standalone while reusing the v1 canonical-value and
    // assignment lemmas. Every fragment comes from the embedded templates.
    let proof = scalar_proof(proof, &contract).replace(
        "-- INCLUDE Assign\n",
        include_str!("native/scalar/Assign.lean"),
    );
    let proof = match contract {
        Contract::GuardedSecond => proof.replace("__HELPER__", "0").replace(
            "-- INCLUDE Verify\n",
            include_str!("native/boolean/SecondVerify.lean"),
        ),
        Contract::GuardedCall(_) => proof.replace("__HELPER__", "1").replace(
            "-- INCLUDE Verify\n",
            include_str!("native/boolean/CallVerify.lean"),
        ),
        Contract::PredicateCall(_) => natural::calls(&proof, 1),
        Contract::Natural(n) => n.proof(&proof),
        Contract::Arithmetic(a) => a.render(&proof),
        _ => proof,
    };
    // Do not amplify a small untrusted source into an unbounded set of
    // repeated Lean templates and source inventories.
    for (path, body) in [
        (&layout.request, request),
        (&layout.spec, spec),
        (&layout.proof, proof),
    ] {
        *remaining = remaining
            .checked_sub(body.len())
            .ok_or_else(|| reject("native proof output exceeds 32 MiB"))?;
        pkg.add(path, body);
    }
    Ok(())
}

// On Anneal's x86_64 target, usize has 64 bits but a distinct MIR type
// from u64. Specialize the same unsigned scalar lemmas for both copy proofs.
fn scalar_proof(template: &str, contract: &Contract) -> String {
    let cast;
    let template = match contract {
        Contract::ByteToChar => {
            cast = template.replace(
                "-- INCLUDE Operation\n",
                include_str!("native/character/CastVerify.lean"),
            );
            cast.as_str()
        }
        Contract::CharBound => {
            return template.replace(
                "-- INCLUDE Operation\n",
                include_str!("native/character/BoundVerify.lean"),
            );
        }
        _ => template,
    };
    if !template.contains("-- INCLUDE Unsigned\n") {
        return template.to_owned();
    }
    let (bits, width, encode, conclusion) = match contract {
        Contract::GhostEquality => (
            64,
            "isize",
            "word",
            include_str!("native/identity/EqualityVerify.lean"),
        ),
        _ => (8, "i8", "byte", include_str!("native/identity/Verify.lean")),
    };
    template
        .replace(
            "-- INCLUDE Unsigned\n",
            include_str!("native/scalar/Unsigned.lean"),
        )
        .replace("-- INCLUDE Contract\n", conclusion)
        .replace("__BITS__", &bits.to_string())
        .replace("__WIDTH__", width)
        .replace("__ENCODE__", encode)
        .replace("__MODULUS__", &(1u128 << bits).to_string())
}

/// One inventory for request generation, private staging and receipt checks.
/// Anneal orders declared files by path components, which can differ from
/// the lexical order of the slash-separated strings a.rs and a/b.rs.
struct Sources<'a> {
    root: &'a str,
    paths: Vec<&'a str>,
}

impl<'a> Sources<'a> {
    fn new(target: &'a crate_target::TargetReport) -> Result<Self> {
        let root = if target.binary {
            "src/main.rs"
        } else {
            "src/lib.rs"
        };
        if target.unix_runtime {
            return Err(reject(
                "native Anneal requests cannot model the Unix runtime for sockets, files or signals",
            ));
        }
        if target.edition != "2024"
            || !target.root.ends_with(".rt")
            || !target.dependencies.is_empty()
            || !target.direct_dependencies.is_empty()
            || target
                .files
                .get(&target.root)
                .is_none_or(|f| f.output != root)
        {
            return Err(reject(
                "expected a self-contained native Rattle target in edition 2024",
            ));
        }
        let mut paths: Vec<_> = target.files.values().map(|f| f.output.as_str()).collect();
        super::validate_set(paths.iter().copied())?;
        if paths
            .iter()
            .any(|p| !p.starts_with("src/") || !p.ends_with(".rs"))
        {
            return Err(reject("expected generated Rust sources under src"));
        }
        paths.sort_unstable_by_key(|s| Path::new(*s));
        Ok(Self { root, paths })
    }
}

fn request(name: &str, sources: &Sources<'_>, root: &str, proof_root: &str) -> String {
    let request = json!({
        "schema_version": 1,
        "compilation": {
            "source_root": ".", "crate_root": sources.root, "crate_name": name,
            "source_files": sources.paths
        },
        "scope": {"kind": "selected_unit", "roots": [root]},
        "proof": {"source_root": proof_root, "sources": [
            {"module": "Spec", "path": "Spec.lean", "role": "specification"},
            {"module": "Proof", "path": "Proof.lean", "role": "proof"}
        ]}
    });
    format!("{request:#}\n")
}

// Reject out-of-family bodies before publication, including changes to branch
// order or operands. The proof later checks real compiled MIR independently.
fn check_body(f: &syn::ItemFn, contract: &Contract) -> Result<()> {
    let mismatch = || reject("generated Rust body does not match a supported proof shape");
    let args: Vec<_> = f
        .sig
        .inputs
        .iter()
        .map(|arg| {
            if let FnArg::Typed(arg) = arg
                && let Pat::Ident(p) = &*arg.pat
            {
                return Ok(&p.ident);
            }
            Err(mismatch())
        })
        .collect::<Result<_>>()?;
    let expected: Block = match (contract, args.as_slice()) {
        (Contract::ByteToChar, [x])
            if f.sig.inputs[0] == parse_quote!(#x: u8) && f.sig.output == parse_quote!(-> char) =>
        {
            parse_quote!({ #x as char })
        }
        (Contract::CharBound, [x])
            if f.sig.inputs[0] == parse_quote!(#x: char)
                && f.sig.output == parse_quote!(-> bool) =>
        {
            let [syn::Stmt::Expr(syn::Expr::Binary(cmp), None)] = &f.block.stmts[..] else {
                return Err(mismatch());
            };
            let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Char(max),
                ..
            }) = &*cmp.right
            else {
                return Err(mismatch());
            };
            if max.value() != char::MAX || !max.suffix().is_empty() {
                return Err(mismatch());
            }
            parse_quote!({ #x <= #max })
        }
        (Contract::GuardedSecond, [_, second]) => parse_quote!({ #second }),
        (Contract::GuardedCall(helper), [value]) => {
            let name = syn::parse_str::<syn::Ident>(helper).map_err(|_| mismatch())?;
            parse_quote!({ #name(true, #value) })
        }
        (Contract::Natural(n), _) => return n.matches(f, &args).then_some(()).ok_or_else(mismatch),
        (Contract::GhostEquality, [x])
            if f.sig.inputs[0] == parse_quote!(#x: usize)
                && f.sig.output == parse_quote!(-> usize) =>
        {
            parse_quote!({ #x })
        }
        (Contract::Constant(value), []) => {
            let literal = proc_macro2::Literal::u8_unsuffixed(*value);
            parse_quote!({ #literal })
        }
        (
            Contract::Identity
            | Contract::PredicateTransport
            | Contract::PredicateCall(_)
            | Contract::EvenHalf
            | Contract::Arithmetic(_),
            [input],
        ) => {
            let expected: FnArg = parse_quote!(#input: u8);
            if f.sig.inputs[0] != expected || f.sig.output != parse_quote!(-> u8) {
                return Err(mismatch());
            }
            match contract {
                Contract::Arithmetic(a) => a.body(input),
                Contract::EvenHalf => parse_quote!({ #input / 2 }),
                Contract::PredicateCall(helper) => {
                    let name = syn::parse_str::<syn::Ident>(helper).map_err(|_| mismatch())?;
                    parse_quote!({ #name(#input) })
                }
                _ => parse_quote!({ #input }),
            }
        }
        (Contract::Maximum, [x, y]) => parse_quote!({ if #x < #y { #y } else { #x } }),
        (Contract::Countdown, [input]) => {
            let Some(syn::Stmt::Expr(syn::Expr::While(loop_expr), None)) = f.block.stmts.first()
            else {
                return Err(mismatch());
            };
            let label = &loop_expr.label;
            let expected: FnArg = parse_quote!(mut #input: u8);
            if f.sig.inputs[0] != expected || f.sig.output != parse_quote!(-> u8) {
                return Err(mismatch());
            }
            parse_quote!({
                #label while #input > 0 {
                    #input -= 1;
                }
                #input
            })
        }
        (Contract::Double, [input]) => {
            let Some(syn::Stmt::Local(local)) = f.block.stmts.first() else {
                return Err(mismatch());
            };
            let Pat::Tuple(tuple) = &local.pat else {
                return Err(mismatch());
            };
            let mut fields = tuple.elems.iter();
            let (Some(Pat::Ident(counter)), Some(Pat::Ident(acc))) = (fields.next(), fields.next())
            else {
                return Err(mismatch());
            };
            let (counter, acc) = (&counter.ident, &acc.ident);
            parse_quote!({
                let (mut #counter, mut #acc) = (#input, 0);
                while #counter > 0 {
                    #counter -= 1;
                    #acc += 2;
                }
                #acc
            })
        }
        _ => return Err(mismatch()),
    };
    if *f.block != expected {
        return Err(mismatch());
    }
    Ok(())
}
