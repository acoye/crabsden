//! Check a complete, contiguous encoder protocol after path resolution.
//! Keep the sink expression, borrows, argument evaluation and error sites.
use super::super::PngBackend;
use super::host_calls::{self, Adapter, direct};
use super::*;
use syn::{Expr, ExprMethodCall, Ident, Pat, Stmt, parse_quote, visit_mut};

pub(super) const INTERFACE: &str = include_str!("../../../runtime/png/src/interface.rs");

// Cargo.lock records available packages, not the active flate2 backend.
// Check every requester that can unify it with this encoder. In particular
// zip 4.6.1's deflate feature enables flate2/zlib-rs transitively.
pub(in crate::modules) fn backend(manifest: &toml::Value, lock: &str) -> Result<PngBackend> {
    use toml::Value;
    let lock: Value = toml::from_str(lock).map_err(|_| invalid())?;
    let entries = lock
        .get("package")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let field = |key| manifest.get("dependencies").and_then(|d| d.get(key));
    let requester = |entry: &Value, key: &str| {
        entry
            .get("dependencies")
            .and_then(Value::as_array)
            .is_some_and(|deps| {
                deps.iter()
                    .filter_map(Value::as_str)
                    .any(|s| s.split_whitespace().next() == Some(key))
            })
    };
    let local = entries
        .iter()
        .find(|p| p.get("name") == manifest.get("package").and_then(|p| p.get("name")))
        .ok_or_else(invalid)?;
    for key in ["flate2", "zip"] {
        if field(key).is_some() != requester(local, key)
            || [
                "dependencies",
                "dev-dependencies",
                "dev_dependencies",
                "build-dependencies",
                "build_dependencies",
            ]
            .iter()
            .any(|table| {
                manifest
                    .get(table)
                    .and_then(Value::as_table)
                    .is_some_and(|deps| {
                        deps.iter().any(|(name, d)| {
                            (*table != "dependencies" && name == key)
                                || d.get("package").and_then(Value::as_str) == Some(key)
                        })
                    })
            })
            || manifest
                .get("features")
                .and_then(Value::as_table)
                .is_some_and(|features| {
                    features
                        .values()
                        .filter_map(Value::as_array)
                        .flatten()
                        .filter_map(Value::as_str)
                        .any(|s| {
                            s.split_once('/')
                                .is_some_and(|(k, _)| k.trim_end_matches('?') == key)
                        })
                })
        {
            return Err(invalid());
        }
    }
    let feature = |dep: &Value, key: &str| {
        matches!(dep.get("features").and_then(Value::as_array).map(Vec::as_slice),
            Some([v]) if v.as_str() == Some(key))
    };
    let mut backend = PngBackend::MinizOxide;
    if let Some(dep) = field("flate2") {
        if !matches!(
            dep.as_str()
                .or_else(|| dep.get("version").and_then(Value::as_str)),
            Some("1" | "1.1.10" | "=1.1.10")
        ) {
            return Err(invalid());
        }
        if let Some(table) = dep.as_table() {
            if table.len() != 2 || !feature(dep, "zlib-rs") {
                return Err(invalid());
            }
            backend = PngBackend::ZlibRs;
        }
    }
    let mut zip = field("zip");
    for entry in entries
        .iter()
        .filter(|p| *p != local && requester(p, "flate2"))
    {
        match entry.get("name").and_then(Value::as_str) {
            Some("png") => continue,
            Some("zip") => {
                let dep = zip.take().ok_or_else(invalid)?;
                if !dep.as_table().is_some_and(|t| t.len() == 3)
                    || !matches!(
                        dep.get("version").and_then(Value::as_str),
                        Some("4.6" | "4.6.1" | "=4.6.1")
                    )
                    || dep.get("default-features").and_then(Value::as_bool) != Some(false)
                    || !feature(dep, "deflate")
                    || entry.get("version").and_then(Value::as_str) != Some("4.6.1")
                    || entry.get("source").and_then(Value::as_str)
                        != Some("registry+https://github.com/rust-lang/crates.io-index")
                    || entry.get("checksum").and_then(Value::as_str)
                        != Some("caa8cd6af31c3b31c6631b8f483848b91589021b28fffe50adada48d4f4d2ed1")
                {
                    return Err(invalid());
                }
                backend = PngBackend::ZlibRs;
            }
            _ => return Err(invalid()),
        }
    }
    if zip.is_some() {
        return Err(invalid());
    }
    Ok(backend)
}

// Match the complete registry closure, including version-qualified miniz
// edges. Do not silently unify png features with another requester.
pub(super) fn reviewed(
    manifest: &toml::Value,
    entries: &[toml::Value],
    local: &toml::Value,
) -> bool {
    use toml::Value;
    let Ok(lock) = toml::from_str::<Value>(include_str!("../../../runtime/png/Cargo.lock")) else {
        return false;
    };
    let Some(reviewed) = lock.get("package").and_then(Value::as_array) else {
        return false;
    };
    let external = |p: &&Value| p.get("source").is_some();
    reviewed
        .iter()
        .filter(external)
        .all(|p| entries.iter().filter(|v| *v == p).count() == 1)
        && entries.iter().all(|p| {
            (!reviewed
                .iter()
                .filter(external)
                .any(|q| p.get("name") == q.get("name"))
                || reviewed.contains(p))
                && (p == local
                    || !p
                        .get("dependencies")
                        .and_then(Value::as_array)
                        .is_some_and(|deps| {
                            deps.iter()
                                .filter_map(Value::as_str)
                                .any(|d| d.split_whitespace().next() == Some("png"))
                        }))
        })
        && !manifest
            .get("features")
            .and_then(Value::as_table)
            .is_some_and(|features| {
                features
                    .values()
                    .filter_map(Value::as_array)
                    .flatten()
                    .filter_map(Value::as_str)
                    .any(|f| f.starts_with("png/") || f.starts_with("png?/"))
            })
}

pub(in crate::modules) fn invalid() -> Diagnostic {
    Diagnostic::new(
        "png-host",
        "expected a checked png 0.18.1 dependency and a direct encoder, header, image and finish sequence",
    )
}

pub(super) fn prefix(parts: &[String]) -> bool {
    let names = parts.iter().map(String::as_str).collect::<Vec<_>>();
    matches!(
        names.as_slice(),
        ["png"] | ["png", "Encoder" | "ColorType" | "BitDepth"]
    )
}

pub(super) fn path(parts: &[String]) -> bool {
    let names = parts.iter().map(String::as_str).collect::<Vec<_>>();
    matches!(
        names.as_slice(),
        ["png", "Encoder", "new"]
            | [
                "png",
                "ColorType",
                "Grayscale" | "Rgb" | "Indexed" | "GrayscaleAlpha" | "Rgba"
            ]
            | [
                "png",
                "BitDepth",
                "One" | "Two" | "Four" | "Eight" | "Sixteen"
            ]
    )
}

fn binding(stmt: &mut Stmt) -> Option<(&Ident, &mut Expr)> {
    let Stmt::Local(local) = stmt else {
        return None;
    };
    let Pat::Ident(p) = &local.pat else {
        return None;
    };
    let init = local.init.as_mut()?;
    (local.attrs.is_empty()
        && p.attrs.is_empty()
        && p.by_ref.is_none()
        && p.subpat.is_none()
        && p.mutability.is_some()
        && init.diverge.is_none())
    .then_some((&p.ident, &mut init.expr))
}

fn method(expr: &mut Expr) -> Option<&mut ExprMethodCall> {
    let Expr::MethodCall(m) = expr else {
        return None;
    };
    (m.attrs.is_empty() && m.turbofish.is_none()).then_some(m)
}

fn receiver(call: &ExprMethodCall, id: &Ident) -> bool {
    matches!(&*call.receiver, Expr::Path(p)
        if p.attrs.is_empty() && p.qself.is_none() && p.path.is_ident(id))
}

fn checked_call<'a>(
    expr: &'a mut Expr,
    id: &Ident,
    key: &str,
    arity: usize,
) -> Option<&'a mut ExprMethodCall> {
    let outer = method(expr)?;
    if !(outer.method == "unwrap" && outer.args.is_empty()
        || outer.method == "expect"
            && outer.args.len() == 1
            && matches!(&outer.args[0], Expr::Lit(x) if x.attrs.is_empty() && matches!(x.lit, syn::Lit::Str(_))))
    {
        return None;
    }
    let call = method(&mut outer.receiver)?;
    (receiver(call, id) && call.method == key && call.args.len() == arity).then_some(call)
}

#[derive(Default)]
struct Protocol {
    operations: BTreeSet<String>,
    invalid: bool,
}

impl Protocol {
    fn sequence(&mut self, encoder: &Ident, rest: &mut [Stmt]) -> Option<()> {
        let mut statements = rest.iter_mut();
        let header = loop {
            let stmt = statements.next()?;
            if matches!(stmt, Stmt::Local(_)) {
                break stmt;
            }
            let Stmt::Expr(expr, Some(_)) = stmt else {
                return None;
            };
            let set = method(expr)?;
            if !receiver(set, encoder) || set.args.len() != 1 {
                return None;
            }
            let Expr::Path(value) = &mut set.args[0] else {
                return None;
            };
            if value.qself.is_some()
                || !value.attrs.is_empty()
                || !Png::external(&value.path)
                || !path(
                    &value
                        .path
                        .segments
                        .iter()
                        .map(|s| name(&s.ident))
                        .collect::<Vec<_>>(),
                )
            {
                return None;
            }
            let variant = &value.path.segments[2].ident;
            self.operations
                .insert(format!("png::Encoder::{}", set.method));
            match (
                name(&set.method).as_str(),
                name(&value.path.segments[1].ident).as_str(),
            ) {
                ("set_color", "ColorType") => {
                    set.method = parse_quote!(crabsden_png_color);
                    value.path = parse_quote!(crate::CrabsdenPngColor::#variant);
                }
                ("set_depth", "BitDepth") => {
                    set.method = parse_quote!(crabsden_png_depth);
                    value.path = parse_quote!(crate::CrabsdenPngDepth::#variant);
                }
                _ => return None,
            }
        };
        let (writer, expr) = binding(header)?;
        checked_call(expr, encoder, "write_header", 0)?.method = parse_quote!(crabsden_png_header);
        let Stmt::Expr(data, Some(_)) = statements.next()? else {
            return None;
        };
        checked_call(data, writer, "write_image_data", 1)?.method = parse_quote!(crabsden_png_data);
        let Stmt::Expr(end, _) = statements.next()? else {
            return None;
        };
        checked_call(end, writer, "finish", 0)?.method = parse_quote!(crabsden_png_finish);
        Some(())
    }
}

impl VisitMut for Protocol {
    fn visit_block_mut(&mut self, block: &mut syn::Block) {
        visit_mut::visit_block_mut(self, block);
        let mut tail = block.stmts.as_mut_slice();
        while let Some((stmt, rest)) = tail.split_first_mut() {
            tail = rest;
            if let Some((id, Expr::Call(call))) = binding(stmt)
                && let Some(p) = direct(call)
                && Png::external(p)
                && p.segments.len() == 3
                && p.segments[1].ident == "Encoder"
                && p.segments[2].ident == "new"
            {
                if !call.attrs.is_empty()
                    || call.args.len() != 3
                    || self.sequence(id, tail).is_none()
                {
                    self.invalid = true;
                    return;
                }
                // Private marker outside the source path allowlist. Any
                // other ::png path is rejected by host_calls, even in macros.
                *call.func = parse_quote!(::png::crabsden_checked_encoder);
            }
        }
    }
}

struct Png;

impl Adapter for Png {
    const MODULE: &'static str = "png";
    const ARGUMENT: &'static str = "__crabsden_png";
    const INTERFACE: &'static str = self::INTERFACE;
    const BRIDGE: &'static str = include_str!("../../../runtime/png/src/bridge.rs");
    const TESTS: bool = true;

    fn error() -> Diagnostic {
        invalid()
    }

    fn parameter() -> syn::FnArg {
        parse_quote!(__crabsden_png: impl crate::CrabsdenPng)
    }

    fn lower(&self, expr: &Expr, operations: &mut BTreeSet<String>) -> Result<Option<Expr>> {
        if let Expr::Call(call) = expr
            && let Some(path) = direct(call)
            && Self::external(path)
            && path.segments.len() == 2
            && path.segments[1].ident == "crabsden_checked_encoder"
        {
            for operation in [
                "Encoder::new",
                "Encoder::write_header",
                "Writer::write_image_data",
                "Writer::finish",
            ] {
                operations.insert(format!("png::{operation}"));
            }
            let args = &call.args;
            return Ok(Some(
                parse_quote!(__crabsden_png.crabsden_png_encoder(#args)),
            ));
        }
        Ok(None)
    }
}

pub(super) fn bind(
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
) -> Result<super::super::HostBinding> {
    if closure.process
        || closure.parser.is_some()
        || closure.compression
        || closure.filesystem
        || !closure.cargo.fields.is_empty()
        || !closure.parameters.is_empty()
    {
        return Err(invalid());
    }
    let mut protocol = Protocol::default();
    if let Some(owners) = closure.callers.get("write_image_data") {
        for owner in owners.keys() {
            index.check_png_scope(owner, &mut closure.modules)?;
        }
    }
    for item in closure.items.values_mut() {
        if let Item::Fn(f) = item {
            protocol.visit_block_mut(&mut f.block);
        }
    }
    if protocol.invalid {
        return Err(invalid());
    }
    let mut binding = host_calls::bind(&Png, index, closure, selected)?;
    binding.operations.extend(protocol.operations);
    Ok(binding)
}
