//! Select one source contract before comparing it with the emitted Rust.
//! The reverse parser owns Rattle syntax and byte ranges. Only the closed
//! postcondition and AnTT fragments below have a native Lean translation.

use crate::anneal::{path_type, safe_identifier};
use std::collections::BTreeMap;
use syn::{FnArg, ItemFn, Meta, Pat, ReturnType, spanned::Spanned};

mod character;
mod modules;
mod natural;
pub(super) use natural::Natural;
mod predicate_transport;
pub(super) use modules::plan;

#[derive(Debug, PartialEq)]
pub(super) enum Contract {
    Constant(u8),
    GuardedSecond,
    GuardedCall(String),
    Arithmetic(super::arithmetic::Arithmetic),
    EvenHalf,
    Identity,
    GhostEquality,
    ByteToChar,
    CharBound,
    Natural(Natural),
    PredicateTransport,
    PredicateCall(String),
    Maximum,
    Double,
    Countdown,
}

#[cfg(test)]
fn select(source: &str, specs: Option<&str>, function: &str) -> Result<Contract, String> {
    let parsed = parse_file(source, function == "main")?;
    let total = crate_total(&parsed.file)?;
    if !modules::declarations(&parsed.file, false)?.is_empty() {
        return Err("unresolved module in single-file selection".into());
    }
    let originals = modules::functions(&parsed.file);
    let target = originals
        .get(function)
        .ok_or("native contract function not found")?;
    contract(&parsed, &originals, source, specs, target, total)
}

struct Parsed {
    file: syn::File,
    program_root: bool,
    erasures: Vec<crate::Erasure>,
    additional_clauses: bool,
}

fn parse_file(source: &str, program_root: bool) -> Result<Parsed, String> {
    let projection = crate::reverse::project(source).map_err(|error| error.to_string())?;
    // Keep attribute attachment and byte offsets intact, including after
    // non-ASCII proof syntax. The ordinary Rust output has compacted ranges.
    let mut masked = source.as_bytes().to_vec();
    let mut additional_clauses = false;
    for edit in &projection.erasures {
        match edit.kind.as_str() {
            // Keep these markers visible. Selected functions and their helpers
            // must still pass the strict attribute checks in typed_inputs.
            "attribute:total" | "attribute:partial" | "attribute:unconfined" => continue,
            // A neighboring whole specification can never serve as an
            // assumption. Selection below independently validates the entry.
            "spec" => additional_clauses = true,
            // Only predicate transport and its caller check selected levels.
            // Precondition shapes are checked separately in classify.
            "level"
            | "logic"
            | "level-argument"
            | "ghost"
            | "requires"
            | "drop-bound"
            | "unconditional-bound" => {
                additional_clauses = true;
            }
            "ensures" | "total_if" | "panics_only_if" | "ghost-member" | "derive:Drop"
            | "model-import" | "model-impl" => {}
            _ => return Err(format!("unsupported native proof form: {}", edit.kind)),
        }
        for byte in &mut masked[edit.start..edit.end] {
            if !matches!(*byte, b'\r' | b'\n') {
                *byte = b' ';
            }
        }
    }
    let text = std::str::from_utf8(&masked).map_err(|error| error.to_string())?;
    let file = syn::parse_file(text).map_err(|error| error.to_string())?;
    let mut erasures = projection.erasures;
    erasures.sort_by_key(|e| e.start);
    // An unconfined function may coexist with a selection only as an
    // explicitly partial free function. Neither the selection nor a helper
    // can then pass the totality check.
    let unconfined = erasures
        .iter()
        .filter(|e| e.kind == "attribute:unconfined")
        .map(|e| e.start..e.end);
    let partial = file.items.iter().filter_map(|item| {
        let syn::Item::Fn(f) = item else { return None };
        if !f.attrs.iter().any(|a| a.path().is_ident("partial")) {
            return None;
        }
        f.attrs
            .iter()
            .find(|a| a.path().is_ident("unconfined"))
            .map(|a| a.span().byte_range())
    });
    if !unconfined.eq(partial) {
        return Err("unconfined is supported only on partial neighbors".into());
    }
    // Outside the standalone entry route, tolerate a whole specification
    // only on an explicitly partial neighbor. It cannot certify any target.
    if !(program_root && erasures.len() == 1) {
        let mut partial = file
            .items
            .iter()
            .filter_map(|item| {
                let syn::Item::Fn(f) = item else { return None };
                (f.sig.ident != "main"
                    && f.attrs
                        .iter()
                        .any(|a| matches!(&a.meta, Meta::Path(p) if p.is_ident("partial"))))
                .then(|| {
                    (
                        f.sig.output.span().byte_range().end,
                        f.block.brace_token.span.open().byte_range().start,
                    )
                })
            })
            .peekable();
        for edit in erasures.iter().filter(|e| e.kind == "spec") {
            while partial.peek().is_some_and(|(_, end)| *end < edit.start) {
                partial.next();
            }
            if !partial
                .next()
                .is_some_and(|(start, end)| start <= edit.start && edit.end <= end)
            {
                return Err("unsupported whole specification outside a program entry".into());
            }
        }
    }
    Ok(Parsed {
        file,
        program_root,
        erasures,
        additional_clauses,
    })
}

fn caller_marker(attr: &syn::Attribute) -> bool {
    attr.path()
        .get_ident()
        .is_some_and(|id| crate::forward::name(id) == "track_caller")
}

fn contract(
    parsed: &Parsed,
    originals: &BTreeMap<String, &ItemFn>,
    source: &str,
    specs: Option<&str>,
    target: &ItemFn,
    crate_total: bool,
) -> Result<Contract, String> {
    let Some(index) = target.attrs.iter().position(caller_marker) else {
        return classify(parsed, originals, source, specs, target, crate_total);
    };
    // The implicit caller location lives outside the MIR locals. A direct
    // byte copy cannot observe or forward it. Keep the actual attribute on
    // the emitted Rust and remove just one plain marker for classification.
    let mut plain = target.clone();
    let marker = plain.attrs.remove(index);
    if marker != syn::parse_quote!(#[track_caller])
        || classify(parsed, originals, source, specs, &plain, crate_total)? != Contract::Identity
    {
        return Err("track_caller requires a total byte identity".into());
    }
    super::check_body(target, &Contract::Identity).map_err(|e| e.message)?;
    Ok(Contract::Identity)
}

fn classify(
    parsed: &Parsed,
    originals: &BTreeMap<String, &ItemFn>,
    source: &str,
    specs: Option<&str>,
    target: &ItemFn,
    crate_total: bool,
) -> Result<Contract, String> {
    let additional_clauses = parsed.additional_clauses;
    let start = target.sig.fn_token.span.byte_range().start;
    let body = target.block.brace_token.span;
    let first = parsed.erasures.partition_point(|edit| edit.start < start);
    let tail = &parsed.erasures[first..];
    let end = tail.partition_point(|edit| edit.start < body.close().byte_range().end);
    if specs.is_none()
        && let Some(proof) = character::parse(target, source, &tail[..end], crate_total)
    {
        super::check_body(target, &proof).map_err(|e| e.message)?;
        return Ok(proof);
    }
    if specs.is_none() && target.sig.output == syn::parse_quote!(-> bool) {
        let proof = boolean(target, source, &tail[..end], crate_total)?;
        super::check_body(target, &proof).map_err(|e| e.message)?;
        return Ok(proof);
    }
    if specs.is_none()
        && let Some(proof) = natural::parse(originals, source, &tail[..end], target, crate_total)
    {
        super::check_body(target, &proof).map_err(|e| e.message)?;
        return Ok(proof);
    }
    if let [level, logic, ghost, guard, post] = &tail[..end]
        && level.kind == "level"
        && logic.kind == "logic"
        && ghost.kind == "ghost"
        && guard.kind == "requires"
        && post.kind == "ensures"
        && level.start >= target.sig.ident.span().byte_range().end
        && level.end <= target.sig.paren_token.span.open().byte_range().start
        && logic.start >= target.sig.output.span().byte_range().end
        && logic.end <= ghost.start
        && ghost.end <= guard.start
        && guard.end <= post.start
        && post.end <= body.open().byte_range().start
        && specs.is_some()
    {
        let names = inputs(target, crate_total, false)?;
        let [name] = names.as_slice() else {
            return Err("expected a single byte input for predicate transport".into());
        };
        let clauses = [level, logic, ghost, guard, post].map(|e| &source[e.start..e.end]);
        let callee = predicate_transport::call(target, name, clauses)
            .ok_or("expected a ghost family applied to the input and result of a direct call")?;
        let proof = Contract::PredicateCall(callee);
        super::check_body(target, &proof).map_err(|e| e.message)?;
        return Ok(proof);
    }
    if let [guard, post] = &tail[..end]
        && guard.kind == "requires"
        && post.kind == "ensures"
        && guard.start >= target.sig.output.span().byte_range().end
        && guard.end <= post.start
        && post.end <= body.open().byte_range().start
        && specs.is_none()
    {
        let names = inputs(target, crate_total, false)?;
        let [name] = names.as_slice() else {
            return Err("expected one byte input for bounded arithmetic".into());
        };
        let clauses = |edit: &crate::Erasure| {
            source[edit.start..edit.end]
                .strip_prefix(&edit.kind)
                .and_then(|s| s.trim_start_matches(' ').strip_prefix('{'))
                .and_then(|s| s.strip_suffix('}'))
                .map(words)
                .ok_or("expected ordinary braced arithmetic clauses")
        };
        let pre = clauses(guard)?;
        let post = clauses(post)?;
        let proof = if pre == [name.as_str(), "%", "2", "≡", "0"]
            && post == ["result", "+", "result", "≡", name.as_str()]
        {
            Contract::EvenHalf
        } else {
            Contract::Arithmetic(
                super::arithmetic::Arithmetic::parse(name, &pre, &post)
                    .ok_or("expected nonempty byte bounds and matching overflow-free arithmetic")?,
            )
        };
        super::check_body(target, &proof).map_err(|e| e.message)?;
        return Ok(proof);
    }
    let (levels, clause) = match &tail[..end] {
        [] => return Err("missing native ensures clause".into()),
        [clause] => (None, clause),
        [level, logic, clause] if level.kind == "level" && logic.kind == "logic" => {
            (Some((level, logic)), clause)
        }
        _ => return Err("unexpected clauses in native contract".into()),
    };
    if clause.start < target.sig.output.span().byte_range().end
        || clause.end > body.open().byte_range().start
    {
        return Err("expected the native contract between the signature and body".into());
    }
    let text = &source[clause.start..clause.end];
    if clause.kind == "spec" {
        if !parsed.program_root
            || parsed.erasures.len() != 1
            || parsed.file.items.len() != 1
            || crate_total
            || specs.is_some()
        {
            return Err("expected a standalone entry specification".into());
        }
        return entry_spec(target, text);
    }
    if clause.kind != "ensures" {
        return Err("expected exactly one native ensures clause before the body".into());
    }
    let terms = text
        .strip_prefix("ensures")
        .and_then(|s| s.trim_start_matches(' ').strip_prefix('{'))
        .and_then(|s| s.strip_suffix('}'))
        .ok_or("expected an ordinary braced ensures clause")?;
    let words = words(terms);
    if let Some((level, logic)) = levels {
        let names = inputs(target, crate_total, false)?;
        let ([input], [path, operand, "result"], Some(module)) =
            (names.as_slice(), words.as_slice(), specs)
        else {
            return Err("expected a single byte input and a predicate transport contract".into());
        };
        if input != operand
            || level.start < target.sig.ident.span().byte_range().end
            || level.end > target.sig.paren_token.span.open().byte_range().start
            || logic.start < target.sig.output.span().byte_range().end
            || logic.end > clause.start
            || !predicate_transport::levels(
                &source[level.start..level.end],
                &source[logic.start..logic.end],
                input,
                None,
            )
            || !path
                .strip_prefix("specs.")
                .is_some_and(|alias| predicate_transport::spec(module, alias))
        {
            return Err("invalid predicate transport levels, arguments or AnTT definition".into());
        }
        // Check the source and projected Rust independently.
        super::check_body(target, &Contract::PredicateTransport).map_err(|e| e.message)?;
        return Ok(Contract::PredicateTransport);
    }
    // A mutable argument is admitted only for the checked countdown shape.
    let countdown = words == ["result", "≡", "0"] && target.sig.inputs.len() == 1;
    let names = inputs(target, crate_total, countdown)?;
    // Neither a literal nor a direct reference to the sole parameter
    // consults the archived AnTT module. Never interpret it as an assumption.
    let contract = match (names.as_slice(), words.as_slice(), specs) {
        ([], ["result", "≡", literal], _) => constant(literal)?,
        ([input], ["result", "≡", value], _) if value == input => Contract::Identity,
        ([_], ["result", "≡", "0"], _) => Contract::Countdown,
        ([input], ["result", "≡", "2", "*", operand], None)
            if !additional_clauses && operand == input =>
        {
            Contract::Double
        }
        ([a, b], ["result", "≡", path, left, right], Some(module))
            if !additional_clauses
                && left == a
                && right == b
                && path
                    .strip_prefix("specs.")
                    .is_some_and(|name| maximum(module, name)) =>
        {
            Contract::Maximum
        }
        _ => {
            return Err("unsupported native postcondition or mismatched AnTT specification".into());
        }
    };
    let output = match contract {
        Contract::Double => "u16",
        _ => "u8",
    };
    if !matches!(&target.sig.output, ReturnType::Type(_, ty) if path_type(ty, output)) {
        return Err(format!("expected a native function returning {output}"));
    }
    Ok(contract)
}

fn boolean(
    target: &ItemFn,
    source: &str,
    clauses: &[crate::Erasure],
    total: bool,
) -> Result<Contract, String> {
    let names = typed_inputs(target, total, false, "bool")?;
    let text = |e: &crate::Erasure| words(&source[e.start..e.end]);
    let after = target.sig.output.span().byte_range().end;
    let before = target.block.brace_token.span.open().byte_range().start;
    match (names.as_slice(), clauses) {
        ([a, b], [guard, post])
            if guard.kind == "requires"
                && post.kind == "ensures"
                && after <= guard.start
                && guard.end <= post.start
                && post.end <= before
                && text(guard) == ["requires", "{", a, "≡", "true", "}"]
                && text(post) == ["ensures", "{", "result", "≡", b, "}"] =>
        {
            Ok(Contract::GuardedSecond)
        }
        ([x], [post])
            if post.kind == "ensures"
                && after <= post.start
                && post.end <= before
                && text(post) == ["ensures", "{", "result", "≡", x, "}"] =>
        {
            let helper = direct(target).ok_or("expected a direct local Boolean call")?;
            if helper == x {
                return Err("shadowed Boolean helper".into());
            }
            Ok(Contract::GuardedCall(helper.to_string()))
        }
        _ => Err("expected a guarded Boolean projection or its direct caller".into()),
    }
}

fn direct(target: &ItemFn) -> Option<&syn::Ident> {
    let syn::Stmt::Expr(syn::Expr::Call(call), None) = target.block.stmts.last()? else {
        return None;
    };
    let syn::Expr::Path(path) = call.func.as_ref() else {
        return None;
    };
    let name = path.path.get_ident()?;
    (name != &target.sig.ident && binding(&name.to_string())).then_some(name)
}

fn constant(literal: &str) -> Result<Contract, String> {
    literal
        .parse::<u8>()
        .ok()
        .filter(|value| value.to_string() == literal)
        .map(Contract::Constant)
        .ok_or_else(|| "expected a canonical decimal u8 postcondition".into())
}

// With no bounds or arguments, this whole triple requires termination,
// excludes panic, assumes only truth and fixes the result. The constant
// template proves those obligations and preservation of caller memory.
fn entry_spec(target: &ItemFn, text: &str) -> Result<Contract, String> {
    if target.sig != syn::parse_quote!(fn main() -> u8)
        || !matches!(target.vis, syn::Visibility::Inherited)
        || !target.attrs.iter().all(|attr| doc(&attr.meta))
    {
        return Err("expected an unmarked native byte entry".into());
    }
    let tokens = words(text);
    let [
        "spec",
        "{",
        "λ",
        "run.",
        "total",
        "(λ",
        "_.",
        "panics_only_if",
        "⊥)",
        "(λ",
        "_.",
        "⊤)",
        "run",
        "(λ",
        "_",
        "result.",
        "result",
        "≡",
        last,
        "}",
    ] = tokens.as_slice()
    else {
        return Err("expected a total panic-free entry triple with a constant result".into());
    };
    let contract = constant(
        last.strip_suffix(')')
            .ok_or("missing postcondition delimiter")?,
    )?;
    // The projected Rust body is checked separately by the module planner.
    super::check_body(target, &contract).map_err(|error| error.message)?;
    Ok(contract)
}

fn crate_total(file: &syn::File) -> Result<bool, String> {
    // Only an unconditional inner attribute establishes the crate default.
    // In particular, total(derives) says nothing about hand-written bodies.
    let mut total = false;
    for attr in &file.attrs {
        match &attr.meta {
            Meta::Path(p) if p.is_ident("total") && !total => total = true,
            meta if doc(meta) => {}
            _ => return Err("unsupported or duplicate native crate attribute".into()),
        }
    }
    Ok(total)
}

fn doc(meta: &Meta) -> bool {
    matches!(meta, Meta::NameValue(pair) if pair.path.is_ident("doc")
        && matches!(&pair.value, syn::Expr::Lit(lit) if matches!(lit.lit, syn::Lit::Str(_))))
}

fn binding(name: &str) -> bool {
    safe_identifier(name)
        && !matches!(
            name,
            "u8" | "u16" | "usize" | "bool" | "char" | "specs" | "result" | "cond" | "ltb"
        )
}

// Proof variables also occur in AnTT clauses. Keep the restrictions on
// that namespace separate from ordinary Rust item and module paths.
fn proof_binding(name: &str) -> bool {
    binding(name) && !matches!(name, "Type" | "abbrev" | "pub" | "use" | "mod" | "where")
}

fn inputs(target: &ItemFn, total: bool, countdown: bool) -> Result<Vec<String>, String> {
    typed_inputs(target, total, countdown, "u8")
}

fn typed_inputs(
    target: &ItemFn,
    mut total: bool,
    countdown: bool,
    ty: &str,
) -> Result<Vec<String>, String> {
    let mut inline = false;
    for attr in &target.attrs {
        if !matches!(attr.style, syn::AttrStyle::Outer) {
            return Err("unexpected inner native function attribute".into());
        }
        match &attr.meta {
            Meta::Path(p) if p.is_ident("total") && !total => total = true,
            Meta::Path(p) if p.is_ident("inline") && !inline => inline = true,
            meta if doc(meta) => {}
            _ => return Err("unsupported or duplicate native function attribute".into()),
        }
    }
    let sig = &target.sig;
    if !total
        || sig.inputs.len() > 2
        || sig.asyncness.is_some()
        || sig.unsafety.is_some()
        || sig.constness.is_some()
        || sig.abi.is_some()
        || sig.variadic.is_some()
        || sig.generics != syn::Generics::default()
    {
        return Err("expected a concrete total native function".into());
    }
    let mut names = Vec::new();
    for arg in &sig.inputs {
        if let FnArg::Typed(arg) = arg
            && arg.attrs.is_empty()
            && path_type(&arg.ty, ty)
            && let Pat::Ident(pat) = arg.pat.as_ref()
            && pat.attrs.is_empty()
            && pat.by_ref.is_none()
            && pat.mutability.is_some() == countdown
            && pat.subpat.is_none()
        {
            let name = pat.ident.to_string();
            if proof_binding(&name) && !names.contains(&name) {
                names.push(name);
                continue;
            }
        }
        return Err(format!(
            "expected distinct plain {ty} arguments without shadowing"
        ));
    }
    Ok(names)
}

fn words(line: &str) -> Vec<&str> {
    line.split(' ').filter(|word| !word.is_empty()).collect()
}

// Both supported AnTT grammars start with the same Nat import. Layout
// matters. Only blank and complete comment lines are trivia.
fn nat_module(module: &str) -> Option<impl Iterator<Item = Vec<&str>>> {
    if module.lines().any(|line| line.contains(char::is_control)) {
        return None;
    }
    let mut lines = module
        .lines()
        .filter(|line| !line.trim_matches(' ').is_empty() && !line.starts_with("-- "))
        .map(|line| {
            if line.starts_with(' ') {
                Vec::new()
            } else {
                words(line)
            }
        });
    (lines.next().as_deref() == Some(&["from", "Prim.Native.Nat", "use", "ℕ"])).then_some(lines)
}

fn maximum(module: &str, name: &str) -> bool {
    let Some(mut lines) = nat_module(module) else {
        return false;
    };
    if !proof_binding(name)
        || lines.next().as_deref() != Some(&["from", "native.Bool", "use", "ltb"])
        || lines.next().as_deref() != Some(&["from", "std.Bool", "use", "cond"])
        || lines.next().as_deref() != Some(&["abbrev", "pub", name, ":", "ℕ", "→", "ℕ", "→", "ℕ"])
    {
        return false;
    }
    let Some(equation) = lines.next() else {
        return false;
    };
    let [head, a, b, "=", "cond", "(ltb", first, second, yes, no] = equation.as_slice() else {
        return false;
    };
    lines.next().is_none()
        && *head == name
        && proof_binding(a)
        && proof_binding(b)
        && a != b
        && *a != name
        && *b != name
        && first == a
        && second.strip_suffix(')') == Some(*b)
        && yes == b
        && no == a
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "#[total] fn status() -> u8 ensures { result ≡ 29 } { 29 }";
    const ECHO: &str =
        "#![total]\npub fn echo(point: u8) -> u8 ensures { result ≡ point } { point }";
    const PICK: &str = "#[inline] #[total] pub fn pick(lo: u8, hi: u8) -> u8
        ensures { result ≡ specs.upper lo hi } { if lo < hi { hi } else { lo } }";
    const MODULE: &str = "-- Synthetic comparison module
from Prim.Native.Nat use ℕ
from native.Bool use ltb
from std.Bool use cond

abbrev pub upper : ℕ → ℕ → ℕ
upper left right = cond (ltb left right) right left";

    #[test]
    fn whole_entry_triples_preserve_every_condition_and_match_the_body() {
        let program = "fn main() -> u8
            spec { λ run. total  (λ _. panics_only_if ⊥)  (λ _. ⊤)  run  (λ _ result. result ≡ 83) }
            { 83 }";
        for value in [0u8, 83, 255] {
            let source = program.replace("83", &value.to_string());
            assert_eq!(select(&source, None, "main"), Ok(Contract::Constant(value)));
        }
        assert!(parse_file(program, false).is_err());
        assert!(select(program, Some(MODULE), "main").is_err());
        for source in [
            program.replace("total", "partial"),
            program.replace("total", "total_if"),
            program.replace("panics_only_if ⊥", "any_effects"),
            program.replace('⊥', "⊤"),
            program.replace('⊤', "⊥"),
            program.replace("λ run.", "λ other."),
            program.replace("run  (λ", "other  (λ"),
            program.replace("λ _ result.", "λ result _."),
            program.replace("result ≡", "other ≡"),
            program.replace("83)", "83) × ⊤"),
            program.replace("83)", "83 + 0)"),
            program.replace("83)", "083)"),
            program.replace("83)", "256)"),
            program.replace("83)", "83"),
            program.replace("total ", "total\t"),
            program.replace("spec {", "spec rows {"),
            program.replace("spec {", "requires { ⊤ } spec {"),
            program.replace("{ 83 }", "ensures { result ≡ 83 } { 83 }"),
            program.replace("{ 83 }", "{ 82 }"),
            program.replace("{ 83 }", "{ 80 + 3 }"),
            program.replace("main()", "main(n: u8)"),
            program.replace("u8", "u16"),
            format!("#[total] {program}"),
            format!("#![total]\n{program}"),
            format!("#[inline] {program}"),
            format!("pub {program}"),
            format!("fn total() {{}} {program}"),
        ] {
            assert!(select(&source, None, "main").is_err(), "{source}");
        }
    }

    #[test]
    fn selects_only_the_requested_contract_with_its_own_attributes() {
        let source = format!("//! π\n{ENTRY}\n{PICK}");
        assert_eq!(select(&source, None, "status"), Ok(Contract::Constant(29)));
        assert_eq!(select(&source, Some(MODULE), "pick"), Ok(Contract::Maximum));
        assert!(select(&source, None, "unknown").is_err());
        assert_eq!(
            select(&source, Some(MODULE), "status"),
            Ok(Contract::Constant(29))
        );
        assert!(select(&source, None, "pick").is_err());
    }

    #[test]
    fn caller_location_is_admitted_only_for_a_direct_total_identity() {
        let marked = ECHO.replace("pub fn", "#[track_caller] pub fn");
        assert_eq!(select(&marked, None, "echo"), Ok(Contract::Identity));
        for source in [
            marked.replace("#![total]", ""),
            marked.replace("track_caller", "track_caller()"),
            marked.replace("track_caller", "r#track_caller"),
            marked.replace("track_caller", "track_caller = true"),
            marked.replace("pub fn", "#[track_caller] pub fn"),
            marked.replace("{ point }", "{ other(point) }"),
            marked.replace("{ point }", "{ let n = point; n }"),
            marked.replace("{ point }", "{ 0 }"),
            marked.replace("≡ point", "≡ 3"),
            marked.replace("point: u8", "mut point: u8"),
            marked.replace("pub fn", "pub extern \"C\" fn"),
            "#[track_caller] #[total] fn echo() -> u8 ensures { result ≡ 8 } { 8 }".into(),
            "#[track_caller] #[total] fn echo(p: u8) -> u8 requires { p < 255 } ensures { result ≡ p + 1 } { p + 1 }".into(),
        ] {
            assert!(select(&source, None, "echo").is_err(), "{source}");
        }
    }

    #[test]
    fn identity_needs_unconditional_totality_and_one_unchanged_binding() {
        assert_eq!(select(ECHO, None, "echo"), Ok(Contract::Identity));
        assert_eq!(
            select(&ECHO.replace("#![total]", "#[total]"), Some(MODULE), "echo"),
            Ok(Contract::Identity)
        );
        for source in [
            ECHO.replace("#![total]", "#![total(derives)]"),
            ECHO.replace("#![total]", "#![cfg_attr(test, total)]"),
            ECHO.replace("#![total]", "#![total] #![total]"),
            ECHO.replace("#![total]", "#![total] #[partial]"),
            ECHO.replace("#![total]", "#![total] #[total]"),
            ECHO.replace("#![total]", "//! #![total]"),
            ECHO.replace("#![total]", "#[total] fn other() {}"),
            ECHO.replace("point: u8", "mut point: u8"),
            ECHO.replace("point: u8", "point: u16"),
            ECHO.replace("point: u8", "point: u8, more: u8"),
            ECHO.replace("point: u8", "#[cfg(test)] point: u8"),
            ECHO.replace("-> u8", "-> u16"),
            ECHO.replace("point", "result"),
            ECHO.replace("point", "specs"),
            ECHO.replace("≡ point", "≡ specs.point"),
            ECHO.replace("≡ point", "≡ other"),
            ECHO.replace("echo(", "echo<level scope>("),
            ECHO.replace("ensures", "ghost attestation: { ℕ } ensures"),
            ECHO.replace("ensures", "requires { True } ensures"),
            ECHO.replace("ensures", "total_if { True } ensures"),
            ECHO.replace("ensures", "panics_only_if { False } ensures"),
            ECHO.replace("ensures", "ensures { result ≡ point } ensures"),
            format!("{ECHO}\nstruct r#u8;"),
            format!("{ECHO}\nfn echo() {{}}"),
        ] {
            assert!(select(&source, Some(MODULE), "echo").is_err(), "{source}");
        }
    }

    #[test]
    fn doubling_binds_the_single_byte_input_to_a_widened_result() {
        const TWICE: &str = "#[total] pub fn twice(units: u8) -> u16
            ensures { result ≡ 2 * units } { 2 * u16::from(units) }";
        assert_eq!(select(TWICE, None, "twice"), Ok(Contract::Double));
        assert!(select(TWICE, Some(MODULE), "twice").is_err());
        for source in [
            TWICE.replace("#[total]", ""),
            TWICE.replace("units: u8", "units: u16"),
            TWICE.replace("units: u8", "units: u8, extra: u8"),
            TWICE.replace("-> u16", "-> u8"),
            TWICE.replace("units", "result"),
            TWICE.replace("ensures", "requires { units < 128 } ensures"),
            TWICE.replace("2 * units", "2 * other"),
            TWICE.replace("2 * units", "units * 2"),
            TWICE.replace("2 * units", "3 * units"),
            TWICE.replace("2 * units", "2 * units + 1"),
            format!("struct r#u16; {TWICE}"),
        ] {
            assert!(select(&source, None, "twice").is_err(), "{source}");
        }
    }

    #[test]
    fn rejects_spoofed_or_conditional_contracts() {
        for source in [
            ENTRY.replace("#[total]", "/* #[total] */"),
            ENTRY.replace("#[total]", "#![total(derives)]"),
            ENTRY.replace("#[total]", "#[total] #[total]"),
            ENTRY.replace("#[total]", "#[inline] #[inline] #[total]"),
            ENTRY.replace("#[total]", "#[cfg(unix)] #[total]"),
            ENTRY.replace("fn", "unsafe fn"),
            ENTRY.replace("status()", "status<T>()"),
            ENTRY.replace("u8", "u16"),
            ENTRY.replace("ensures", "requires { True } ensures"),
            ENTRY.replace("ensures", "ensures { True } ensures"),
            ENTRY.replace("ensures", "ensures io"),
            ENTRY.replace("29 } {", "256 } {"),
            ENTRY.replace("29 } {", "29 → False } {"),
            ENTRY.replace("ensures { result ≡ 29 }", "/* ensures { result ≡ 29 } */"),
            format!("{ENTRY}\n{ENTRY}"),
            format!("ghost {{ use Elsewhere as specs }}; {ENTRY}"),
            format!("struct r#u8; {ENTRY}"),
            format!("use elsewhere::*; {ENTRY}"),
            format!("fn other() {{ let text = r#\"{ENTRY}\"#; }}"),
        ] {
            assert!(select(&source, None, "status").is_err(), "{source}");
        }
    }

    #[test]
    fn requires_exact_arguments_and_complete_external_semantics() {
        for source in [
            PICK.replace("lo hi", "hi lo"),
            PICK.replace("lo:", "hi:"),
            PICK.replace("lo", "result"),
            PICK.replace("lo", "specs"),
            PICK.replace("lo:", "mut lo:"),
            PICK.replace("lo: u8", "lo: i8"),
            PICK.replace("upper", "lower"),
            format!("mod specs {{}} {PICK}"),
        ] {
            assert!(select(&source, Some(MODULE), "pick").is_err(), "{source}");
        }
        for module in [
            MODULE.replace("std.Bool", "unknown.Bool"),
            format!("-- ignored\rpostulate hidden : False\n{MODULE}"),
            MODULE.replace("abbrev pub", "postulate"),
            MODULE.replace("ltb left right", "ltb right left"),
            MODULE.replace(") right left", ") left right"),
            MODULE.replace("left", "cond"),
            MODULE.replace("left", "Type"),
            MODULE.replace("right", "abbrev"),
            MODULE.replace("left", "right"),
            MODULE.replace("upper left", " upper left"),
            format!("{MODULE}\npostulate anything : False"),
            format!("{MODULE}\n{MODULE}"),
        ] {
            assert!(select(PICK, Some(&module), "pick").is_err(), "{module}");
        }
    }
}
