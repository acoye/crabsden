//! Bind descriptor operations only after resolving their declaring imports.
//! Keep platform constants native. The bridge performs the same system calls
//! and converts the error at the original question-mark boundary.
use super::host_calls::{self, Adapter, direct};
use super::*;
use syn::{Expr, Path, parse_quote};
mod directory;

impl super::super::HostBinding {
    pub(crate) fn filesystem_bridge(&self) -> &'static str {
        if self.operations.contains(directory::OP) {
            concat!(
                include_str!("../../../runtime/filesystem/src/bridge.rs"),
                include_str!("../../../runtime/filesystem/src/entries.rs")
            )
        } else {
            Filesystem::BRIDGE
        }
    }
    pub(super) fn filesystem_interface(&self) -> &'static str {
        if self.operations.contains(directory::OP) {
            concat!(
                include_str!("../../../runtime/filesystem/src/interface.rs"),
                include_str!("../../../runtime/filesystem/src/directory.rs")
            )
        } else {
            INTERFACE
        }
    }
}

pub(super) const INTERFACE: &str = include_str!("../../../runtime/filesystem/src/interface.rs");

pub(in crate::modules) fn invalid() -> Diagnostic {
    Diagnostic::new(
        "filesystem-host",
        "expected reviewed rustix filesystem operations, native flags and direct callers",
    )
}

pub(super) fn prefix(parts: &[String]) -> bool {
    matches!(parts, [r] if r == "rustix")
        || matches!(parts, [r,m] if r == "rustix" && matches!(m.as_str(), "fs" | "io"))
        || matches!(parts, [r,m,k] if r == "rustix" && ((m == "fs" && matches!(k.as_str(), "Mode" | "Dir" | "FileType")) || (m == "io" && k == "Errno")))
}

pub(super) fn path(parts: &[String]) -> bool {
    match parts {
        [r, m, k] => {
            r == "rustix" && m == "fs" && matches!(k.as_str(), "open" | "openat" | "OFlags")
        }
        [r, m, k, v] if r == "rustix" => match (m.as_str(), k.as_str()) {
            ("fs", "Mode") => v == "empty",
            ("fs", "Dir") => v == "read_from",
            ("fs", "FileType") => v == "Directory",
            ("fs", "OFlags") => flag(v).is_some(),
            ("io", "Errno") => errno(v).is_some(),
            _ => false,
        },
        _ => false,
    }
}

fn flag(s: &str) -> Option<syn::Ident> {
    Some(match s {
        "RDONLY" => parse_quote!(ReadOnly),
        "NOFOLLOW" => parse_quote!(NoFollow),
        "CLOEXEC" => parse_quote!(CloseOnExec),
        "DIRECTORY" => parse_quote!(Directory),
        "NONBLOCK" => parse_quote!(NonBlocking),
        _ => return None,
    })
}

fn errno(s: &str) -> Option<syn::Ident> {
    Some(match s {
        "LOOP" => parse_quote!(Loop),
        "NOSPC" => parse_quote!(NoSpace),
        "NOENT" => parse_quote!(NotFound),
        "EXIST" => parse_quote!(Exists),
        "ACCESS" => parse_quote!(Access),
        "PERM" => parse_quote!(Permission),
        "NOTDIR" => parse_quote!(NotDirectory),
        "INTR" => parse_quote!(Interrupted),
        _ => return None,
    })
}

fn plain(expr: &Expr) -> Option<&Path> {
    match expr {
        Expr::Path(p)
            if p.qself.is_none()
                && p.attrs.is_empty()
                && p.path.segments.iter().all(|s| s.arguments.is_none()) =>
        {
            Some(&p.path)
        }
        _ => None,
    }
}

fn member<'a>(p: &'a Path, module: &str, ty: &str) -> Option<&'a syn::Ident> {
    (Filesystem::external(p)
        && p.segments.len() == 4
        && p.segments[1].ident == module
        && p.segments[2].ident == ty)
        .then(|| &p.segments[3].ident)
}

// In a const initializer the bitflags crate provides const union. Expand
// only trees of native constants without evaluating user code or duplicating
// effects. Native BitOr on the very same flag type combines them at runtime.
fn flags(expr: &Expr, ops: &mut BTreeSet<String>) -> Option<Expr> {
    if let Expr::MethodCall(m) = expr
        && m.attrs.is_empty()
        && m.method == "union"
        && m.args.len() == 1
        && m.turbofish.is_none()
    {
        let left = flags(&m.receiver, ops)?;
        let right = flags(&m.args[0], ops)?;
        return Some(parse_quote!((#left | #right)));
    }
    let label = name(member(plain(expr)?, "fs", "OFlags")?);
    let id = flag(&label)?;
    ops.insert(format!("rustix::fs::OFlags::{label}"));
    Some(parse_quote!(__crabsden_fs.crabsden_flag(crate::CrabsdenFlag::#id)))
}

#[derive(Default)]
struct Filesystem {
    constants: BTreeMap<String, (Expr, BTreeSet<String>)>,
}

impl Adapter for Filesystem {
    const MODULE: &'static str = "rustix";
    const ARGUMENT: &'static str = "__crabsden_fs";
    const INTERFACE: &'static str = self::INTERFACE;
    const BRIDGE: &'static str = include_str!("../../../runtime/filesystem/src/bridge.rs");

    fn error() -> Diagnostic {
        invalid()
    }

    fn parameter() -> syn::FnArg {
        parse_quote!(__crabsden_fs: impl crate::CrabsdenFilesystem)
    }
    fn parameter_for(ops: &BTreeSet<String>) -> syn::FnArg {
        if ops.contains(directory::OP) {
            parse_quote!(__crabsden_fs: impl crate::CrabsdenDirectory)
        } else {
            Self::parameter()
        }
    }

    fn check(&self, sig: &syn::Signature, ops: &BTreeSet<String>) -> Result<()> {
        if ops.contains("rustix::fs::open") || ops.contains("rustix::fs::openat") {
            // The original ? converts Errno straight into io::Error.
            // A custom residual could distinguish an intermediate conversion.
            let expected: syn::ReturnType = parse_quote!(-> ::std::io::Result<::std::fs::File>);
            if sig.output != expected {
                return Err(invalid());
            }
        }
        Ok(())
    }

    fn lower(&self, expr: &Expr, ops: &mut BTreeSet<String>) -> Result<Option<Expr>> {
        if let Expr::ForLoop(node) = expr {
            return directory::lower(node, ops);
        }
        if let Some(key) = plain(expr).and_then(host_calls::local)
            && let Some((out, evidence)) = self.constants.get(&key)
        {
            ops.extend(evidence.iter().cloned());
            return Ok(Some(out.clone()));
        }
        if let Some(out) = flags(expr, ops) {
            return Ok(Some(out));
        }
        if let Expr::MethodCall(m) = expr
            && m.attrs.is_empty()
            && m.method == "raw_os_error"
            && m.turbofish.is_none()
            && m.args.is_empty()
            && let Some(label) = plain(&m.receiver).and_then(|p| member(p, "io", "Errno"))
        {
            let code = errno(&name(label)).ok_or_else(invalid)?;
            ops.insert(format!("rustix::io::Errno::{label}"));
            return Ok(Some(
                parse_quote!(__crabsden_fs.crabsden_errno(crate::CrabsdenErrno::#code)),
            ));
        }
        if let Expr::MethodCall(m) = expr
            && m.attrs.is_empty()
            && m.method == "into"
            && m.turbofish.is_none()
            && m.args.is_empty()
            && let Expr::Try(t) = &*m.receiver
            && t.attrs.is_empty()
            && let Expr::Call(call) = &*t.expr
            && call.attrs.is_empty()
            && let Some(p) = direct(call)
            && Self::external(p)
            && p.segments.len() == 3
            && p.segments[1].ident == "fs"
        {
            let mut args = call.args.iter();
            let Some(Expr::Call(mode)) = args.next_back() else {
                return Err(invalid());
            };
            if !mode.args.is_empty()
                || !mode.attrs.is_empty()
                || !direct(mode)
                    .and_then(|p| member(p, "fs", "Mode"))
                    .is_some_and(|id| id == "empty")
            {
                return Err(invalid());
            }
            let op = name(&p.segments[2].ident);
            let first = args.next().ok_or_else(invalid)?;
            let second = args.next().ok_or_else(invalid)?;
            let out = match (op.as_str(), args.next()) {
                ("open", None) => {
                    parse_quote!(__crabsden_fs.crabsden_open(#first, #second)?.into())
                }
                ("openat", Some(third)) if args.next().is_none() => {
                    parse_quote!(__crabsden_fs.crabsden_openat(#first, #second, #third)?.into())
                }
                _ => return Err(invalid()),
            };
            ops.insert(format!("rustix::fs::{op}"));
            return Ok(Some(out));
        }
        Ok(None)
    }
}

pub(super) fn bind(
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
    imports: &mut serde_derive::Imports,
) -> Result<super::super::HostBinding> {
    if closure.compression || closure.process || !closure.cargo.fields.is_empty() {
        return Err(invalid());
    }
    let mut adapter = Filesystem::default();
    let mut consumed = Vec::new();
    for (id, item) in &closure.items {
        if let Item::Const(c) = item
            && *c.ty == parse_quote!(::rustix::fs::OFlags)
        {
            let mut ops = BTreeSet::new();
            if !c.attrs.is_empty()
                || !c.generics.params.is_empty()
                || c.generics.where_clause.is_some()
                || matches!(c.vis, syn::Visibility::Public(_))
            {
                return Err(invalid());
            }
            let value = flags(&c.expr, &mut ops).ok_or_else(invalid)?;
            if adapter
                .constants
                .insert(name(&c.ident), (value, ops))
                .is_some()
            {
                return Err(invalid());
            }
            consumed.push(id.clone());
        }
    }
    for id in consumed {
        closure.items.remove(&id);
    }
    let mut host = host_calls::bind(&adapter, index, closure, selected)?;
    if host.operations.contains(directory::OP) {
        directory::check_dispatch(index, closure, imports)?;
    }
    host.interface_sha256 = crate::package::digest(host.filesystem_interface());
    host.rust_backend_sha256 = crate::package::digest(host.filesystem_bridge());
    Ok(host)
}
