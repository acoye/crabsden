//! Bind only canonical constructors after resolution. Rust callers can
//! supply the reviewed codec without executing Cargo during translation.
use super::super::CompressionHost;
use super::*;

pub(super) const INTERFACE: &str = include_str!("../../../runtime/compression/src/interface.rs");

pub(super) fn invalid() -> Diagnostic {
    Diagnostic::new(
        "compression-host",
        "expected supported flate2 stream operations with direct callers and verified registry inputs",
    )
}

// Imports are walked before the caller's remaining segments. A prefix is
// only an intermediate result and never admissible as an executable path.
pub(super) fn prefix(parts: &[String]) -> bool {
    let names = parts.iter().map(String::as_str).collect::<Vec<_>>();
    matches!(
        names.as_slice(),
        ["flate2"]
            | [
                "flate2",
                "write" | "bufread" | "Compression" | "Decompress" | "Status" | "FlushDecompress"
            ]
            | ["flate2", "write", "GzEncoder" | "ZlibEncoder"]
            | ["flate2", "bufread", "GzDecoder"]
    )
}

pub(super) fn path(parts: &[String]) -> bool {
    let names = parts.iter().map(String::as_str).collect::<Vec<_>>();
    matches!(
        names.as_slice(),
        ["flate2", "write", "GzEncoder" | "ZlibEncoder", "new"]
            | ["flate2", "bufread", "GzDecoder", "new"]
            | ["flate2", "Decompress", "new"]
            | [
                "flate2",
                "Compression",
                "fast" | "best" | "none" | "default"
            ]
            | ["flate2", "Status", "StreamEnd" | "Ok" | "BufError"]
            | ["flate2", "FlushDecompress", "None" | "Sync" | "Finish"]
    )
}

use super::host_calls::{self, Adapter, direct};
use syn::{Expr, Path, parse_quote};

struct Codec;

impl Codec {
    fn constructor(
        operations: &mut BTreeSet<String>,
        call: &syn::ExprCall,
        path: &Path,
    ) -> Option<Expr> {
        let names = path
            .segments
            .iter()
            .map(|s| name(&s.ident))
            .collect::<Vec<_>>();
        let mut args = call.args.iter();
        let first = args.next()?;
        let expr: Expr = match names
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            [
                "flate2",
                "write",
                encoder @ ("GzEncoder" | "ZlibEncoder"),
                "new",
            ] => {
                let Expr::Call(level) = args.next()? else {
                    return None;
                };
                if !level.args.is_empty() || !level.attrs.is_empty() {
                    return None;
                }
                let p = direct(level)?;
                if !Self::external(p)
                    || p.segments.len() != 3
                    || p.segments[1].ident != "Compression"
                {
                    return None;
                }
                let level: Expr = match name(&p.segments[2].ident).as_str() {
                    "none" => parse_quote!(crate::CrabsdenLevel::None),
                    "fast" => parse_quote!(crate::CrabsdenLevel::Fast),
                    "best" => parse_quote!(crate::CrabsdenLevel::Best),
                    "default" => parse_quote!(crate::CrabsdenLevel::Default),
                    _ => return None,
                };
                if *encoder == "GzEncoder" {
                    parse_quote!(__crabsden_codec.crabsden_gzip(#first, #level))
                } else {
                    parse_quote!(__crabsden_codec.crabsden_zlib(#first, #level))
                }
            }
            ["flate2", "bufread", "GzDecoder", "new"] => {
                parse_quote!(__crabsden_codec.crabsden_decoder(#first))
            }
            ["flate2", "Decompress", "new"] => {
                parse_quote!(__crabsden_codec.crabsden_inflate(#first))
            }
            _ => return None,
        };
        if args.next().is_some() {
            return None;
        }
        operations.insert(names.join("::"));
        Some(expr)
    }
}

impl Adapter for Codec {
    const MODULE: &'static str = "flate2";
    const ARGUMENT: &'static str = "__crabsden_codec";
    const INTERFACE: &'static str = self::INTERFACE;
    const BRIDGE: &'static str = include_str!("../../../runtime/compression/src/bridge.rs");
    const TESTS: bool = true;

    fn error() -> Diagnostic {
        invalid()
    }

    fn parameter() -> syn::FnArg {
        parse_quote!(__crabsden_codec: impl crate::CrabsdenCompression)
    }

    fn lower(&self, expr: &Expr, operations: &mut BTreeSet<String>) -> Result<Option<Expr>> {
        if let Expr::Call(call) = expr
            && let Some(p) = direct(call)
            && Self::external(p)
        {
            if !call.attrs.is_empty() {
                return Err(invalid());
            }
            return Self::constructor(operations, call, p)
                .map(Some)
                .ok_or_else(invalid);
        }
        Ok(None)
    }

    fn remaining_path(&self, path: &mut Path) -> Result<()> {
        let ids = path
            .segments
            .iter()
            .map(|s| name(&s.ident))
            .collect::<Vec<_>>();
        if !self::path(&ids)
            || ids.len() != 3
            || path.segments.iter().any(|s| !s.arguments.is_none())
        {
            return Err(invalid());
        }
        let member = &path.segments[2].ident;
        *path = match ids[1].as_str() {
            "Status" => parse_quote!(crate::CrabsdenStatus::#member),
            "FlushDecompress" => parse_quote!(crate::CrabsdenFlush::#member),
            _ => {
                return Err(invalid());
            }
        };
        Ok(())
    }
}

pub(super) fn bind(
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
) -> Result<CompressionHost> {
    host_calls::bind(&Codec, index, closure, selected)
}
