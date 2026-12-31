//! Preserve the explicit Rust unwind boundary. Never route recovery through
//! Rattle's aborting panic implementation or infer an unwind assertion.
use super::host_calls::{self, Adapter, direct};
use super::*;
use crate::package::Package;
use syn::{Expr, Path, parse_quote};
pub(in crate::modules::slice) mod shared;

pub(super) const INTERFACE: &str = include_str!("unwind/interface.rs");
const BRIDGE: &str = include_str!("unwind/bridge.rs");

pub(super) fn path(parts: &[String]) -> bool {
    matches!(parts, [root, module, op] if root == "std" && module == "panic"
        && matches!(op.as_str(),"catch_unwind" | "AssertUnwindSafe"))
}

pub(super) fn invalid() -> Diagnostic {
    Diagnostic::new(
        "unwind-host",
        "expected a direct catch_unwind(AssertUnwindSafe(closure)).unwrap_or(fallback) with ordinary direct callers",
    )
}

pub(crate) fn contract() -> Diagnostic {
    Diagnostic::new(
        "totality-unwind",
        "a callback that may unwind requires a Rust host and cannot carry a totality or Anneal claim",
    )
}

struct Unwind;
impl Adapter for Unwind {
    const MODULE: &'static str = "catch_unwind";
    const ARGUMENT: &'static str = "__crabsden_unwind";
    const INTERFACE: &'static str = self::INTERFACE;
    const BRIDGE: &'static str = self::BRIDGE;

    fn error() -> Diagnostic {
        invalid()
    }
    fn parameter() -> syn::FnArg {
        parse_quote!(__crabsden_unwind: impl crate::CrabsdenUnwind)
    }
    fn external(p: &Path) -> bool {
        p.leading_colon.is_some()
            && path(
                &p.segments
                    .iter()
                    .map(|s| name(&s.ident))
                    .collect::<Vec<_>>(),
            )
    }
    fn lower(&self, expr: &Expr, ops: &mut BTreeSet<String>) -> Result<Option<Expr>> {
        let Expr::MethodCall(m) = expr else {
            return Ok(None);
        };
        let Expr::Call(c) = &*m.receiver else {
            return Ok(None);
        };
        if !direct(c).is_some_and(|p| *p == parse_quote!(::std::panic::catch_unwind)) {
            return Ok(None);
        }
        let Some(Expr::Call(w)) = c.args.first() else {
            return Err(invalid());
        };
        let Some(Expr::Closure(callback)) = w.args.first() else {
            return Err(invalid());
        };
        if !m.attrs.is_empty()
            || m.method != "unwrap_or"
            || m.turbofish.is_some()
            || m.args.len() != 1
            || !c.attrs.is_empty()
            || c.args.len() != 1
            || !w.attrs.is_empty()
            || w.args.len() != 1
            || !direct(w).is_some_and(|p| *p == parse_quote!(::std::panic::AssertUnwindSafe))
            || !callback.attrs.is_empty()
            || !callback.inputs.is_empty()
            || callback.asyncness.is_some()
        {
            return Err(invalid());
        }
        let fallback = &m.args[0];
        ops.insert("std::panic::catch_unwind".into());
        ops.insert("std::panic::AssertUnwindSafe".into());
        // Keep eager fallback evaluation *after* the call. Even drops of
        // an unused fallback or a caught payload can themselves panic.
        Ok(Some(
            parse_quote!(__crabsden_unwind.crabsden_unwind(#callback).unwrap_or(#fallback)),
        ))
    }
}

pub(super) fn bind(
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
) -> Result<super::super::HostBinding> {
    if closure.process
        || closure.compression
        || closure.png
        || closure.filesystem
        || closure.json
        || closure.parser.is_some()
        || !closure.cargo.fields.is_empty()
    {
        return Err(invalid());
    }
    closure.prelude.insert("FnOnce".to_string());
    host_calls::bind(&Unwind, index, closure, selected)
}

pub(crate) fn companion(package: &mut Package, name: &str) -> Result<()> {
    let rt = package.file("src/lib.rt").ok_or_else(invalid)?;
    let mut projection = crate::to_rust(rt, name)?;
    let mut rust = projection
        .file("src/lib.rs")
        .ok_or_else(invalid)?
        .to_owned();
    rust.push('\n');
    rust.push_str(BRIDGE);
    projection.add("src/lib.rs", rust.clone());
    crate::checks::compile(projection)?;
    package.add("adapters/unwind.rs", rust);
    package.report.obligations.push("Pass CrabsdenRustUnwind to the functions in resolution.unwind_host. The checked adapters/unwind.rs companion calls the Rust closure once on the current thread. A normal return, including Err, passes through unchanged. The fallback is evaluated eagerly after the call and used only on a caught unwind. Preserve the original AssertUnwindSafe justification, panic hooks, payload drops and build panic strategy. Aborts cannot be caught. Native Rattle panics abort, so recovery requires running the callback in an unwinding Rust host. No execution or proof is implied.".into());
    Ok(())
}
