//! Bind the Rattle Linux namespace to an owned socket runtime. Keep caller
//! scopes (including macro_rules! hygiene) intact by editing the import,
//! never a bare function or method name.
pub(super) mod borrowed;
mod origin;
use crate::{
    Diagnostic, Result,
    forward::{self, name},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};
use syn::{
    Expr, Item, UseTree,
    visit::{self, Visit},
};

pub(super) const OBLIGATION: &str = "The socket adapter accepts only descriptors created by its IPv4/IPv6 TCP and UDP operations. Review descriptor provenance, concurrent close, Linux address layouts, length and flag preconditions, blocking and signal behavior. Socket options, buffer sizes and errors follow host capabilities. No syscall trace, network policy or liveness proof carries over.";

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "linux-socket",
        "expected unshadowed std Linux socket calls on adapter-owned descriptors without external raw handles",
    )
}

#[derive(Default)]
struct Plan {
    edits: Vec<Range<usize>>,
    modules: BTreeSet<String>,
    members: BTreeMap<String, String>,
    opens_socket: bool,
    writes: bool,
    unsupported: Vec<String>,
    ambiguous: bool,
    external_handle: bool,
}

// Keep this list closed. A module import binds *all* its operations, so
// mixing raw calls with sockets must not redirect them to the adapter.
fn socket_operation(op: &str) -> bool {
    if let Some(option) = op
        .strip_prefix("getsockopt_")
        .or_else(|| op.strip_prefix("setsockopt_"))
    {
        return op == "getsockopt_type"
            || matches!(
                option,
                "sndbuf"
                    | "rcvbuf"
                    | "reuseport"
                    | "keepidle"
                    | "keepintvl"
                    | "keepcnt"
                    | "ipv6_unicast_hops"
                    | "ipv6_multicast_hops"
                    | "ipv6_v6only"
                    | "linger"
            );
    }
    matches!(
        op,
        "socket"
            | "close"
            | "bind"
            | "connect"
            | "listen"
            | "getsockname"
            | "accept"
            | "accept4_no_address"
            | "recvfrom_no_address"
            | "recvfrom"
            | "sendto"
            | "write"
    )
}

impl Plan {
    fn bindings(&mut self, tree: &UseTree) {
        let (original, bound) = match tree {
            UseTree::Group(g) => {
                for child in &g.items {
                    self.bindings(child);
                }
                return;
            }
            UseTree::Name(n) => (&n.ident, &n.ident),
            UseTree::Rename(r) => (&r.ident, &r.rename),
            _ => return,
        };
        match name(original).as_str() {
            "self" => {
                self.modules.insert(if bound == "self" {
                    "linux".into()
                } else {
                    name(bound)
                });
            }
            _ => {
                self.ambiguous |= self.members.insert(name(bound), name(original)).is_some();
            }
        }
    }

    fn import(&mut self, item: &syn::ItemUse) {
        let UseTree::Path(root) = &item.tree else {
            return;
        };
        let UseTree::Path(os) = &*root.tree else {
            return;
        };
        if name(&root.ident) != "std" || name(&os.ident) != "os" {
            return;
        }
        match &*os.tree {
            UseTree::Name(n) if name(&n.ident) == "linux" => {
                self.modules.insert("linux".into());
            }
            UseTree::Rename(r) if name(&r.ident) == "linux" => {
                self.modules.insert(name(&r.rename));
            }
            UseTree::Path(p) if name(&p.ident) == "linux" => self.bindings(&p.tree),
            _ => return,
        }
        self.ambiguous |= !matches!(item.vis, syn::Visibility::Inherited)
            || item.attrs.iter().any(|a| !a.path().is_ident("doc"));
        let start = item.leading_colon.as_ref().map_or_else(
            || root.ident.span().byte_range().start,
            |token| token.spans[0].byte_range().start,
        );
        self.edits.push(start..os.ident.span().byte_range().end);
    }

    fn operation(&self, path: &syn::Path) -> Option<String> {
        if path.segments.iter().any(|s| !s.arguments.is_none()) {
            return None;
        }
        let segments: Vec<_> = path.segments.iter().map(|s| name(&s.ident)).collect();
        match segments.as_slice() {
            [root, os, module, method] if root == "std" && os == "os" && module == "linux" => {
                Some(method.clone())
            }
            [module, method] if path.leading_colon.is_none() && self.modules.contains(module) => {
                Some(method.clone())
            }
            [alias] if path.leading_colon.is_none() => self.members.get(alias).cloned(),
            _ => None,
        }
    }

    fn discover(&mut self, file: &syn::File) {
        // Imports have whole-module scope. Index these before resolving any
        // expression. A nested namespace needs its own independent proof.
        for item in &file.items {
            if let Item::Use(u) = item {
                self.ambiguous |= forward::has_glob(&u.tree);
                self.import(u);
            }
        }
        for item in &file.items {
            let names = forward::defined_names(item);
            self.ambiguous |= names.iter().any(|s| s == "std");
            self.ambiguous |= matches!(item, Item::Mod(_) | Item::ExternCrate(_));
            if let Item::Fn(f) = item {
                self.ambiguous |= f
                    .attrs
                    .iter()
                    .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"));
            }
            visit::visit_item(self, item);
        }
    }
}

fn raw_handle(id: &syn::Ident) -> bool {
    matches!(
        name(id).as_str(),
        "AsRawFd"
            | "AsFd"
            | "FromRawFd"
            | "IntoRawFd"
            | "as_raw_fd"
            | "into_raw_fd"
            | "from_raw_fd"
    )
}

impl<'ast> Visit<'ast> for Plan {
    fn visit_item(&mut self, _: &'ast Item) {
        self.ambiguous = true;
    }

    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        self.ambiguous |= self.members.contains_key(&name(&pat.ident));
        visit::visit_pat_ident(self, pat);
    }

    fn visit_type_param(&mut self, param: &'ast syn::TypeParam) {
        let id = name(&param.ident);
        self.ambiguous |= self.modules.contains(&id) || id == "std";
        visit::visit_type_param(self, param);
    }

    fn visit_ident(&mut self, id: &'ast syn::Ident) {
        self.external_handle |= raw_handle(id);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        // A second alias can hide a non-socket operation behind another
        // binding. Keep a single authoritative path for each import.
        if let UseTree::Path(p) = &item.tree {
            self.ambiguous |= matches!(name(&p.ident).as_str(), "self" | "super" | "crate")
                || self.modules.contains(&name(&p.ident));
        } else {
            self.ambiguous = true;
        }
        visit::visit_item_use(self, item);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path.segments.len() > 1
            && path
                .segments
                .first()
                .is_some_and(|p| matches!(name(&p.ident).as_str(), "self" | "crate" | "super"))
        {
            self.ambiguous |= path.segments.iter().skip(1).any(|s| {
                let id = name(&s.ident);
                self.modules.contains(&id) || self.members.contains_key(&id)
            });
        }
        visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // Never rewrite tokens of an opaque macro, including formatting
        // expressions. A local macro could stringify the original argument.
        let mut pending = vec![mac.tokens.clone()];
        while let Some(stream) = pending.pop() {
            let mut tokens = stream.into_iter().peekable();
            while let Some(token) = tokens.next() {
                match token {
                    proc_macro2::TokenTree::Group(g) => pending.push(g.stream()),
                    proc_macro2::TokenTree::Ident(id) => {
                        let n = name(&id);
                        self.external_handle |= raw_handle(&id);
                        self.ambiguous |= matches!(n.as_str(), "use" | "mod" | "extern")
                            || (n == "std"
                                && !matches!(tokens.peek(),Some(proc_macro2::TokenTree::Punct(p)) if p.as_char()==':'));
                    }
                    _ => {}
                }
            }
        }
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(p) = &*call.func
            && p.qself.is_none()
            && let Some(operation) = self.operation(&p.path)
        {
            self.opens_socket |= operation == "socket";
            self.writes |= operation == "write";
            if !socket_operation(&operation) {
                self.unsupported.push(operation);
            }
            if p.path.segments.len() == 4 {
                let start = p.path.leading_colon.as_ref().map_or_else(
                    || p.path.segments[0].ident.span().byte_range().start,
                    |token| token.spans[0].byte_range().start,
                );
                self.edits
                    .push(start..p.path.segments[1].ident.span().byte_range().end);
            }
        }
        visit::visit_expr_call(self, call);
    }
}

// Report only resolved operation names. Keep call sites in source order,
// exclude opaque macro tokens and bound the size of a diagnostic even for
// a file with many invented or excessively long names.
fn missing_bindings(first: &str, calls: &[String], writes: bool) -> Diagnostic {
    const LIMIT: usize = 32;
    fn label(name: &str) -> &str {
        if name.len() <= 80 {
            name
        } else {
            "<long identifier>"
        }
    }

    let transfers = calls
        .iter()
        .any(|op| matches!(op.as_str(), "tee" | "splice"));
    let mut message = if transfers {
        format!(
            "std::os::linux::{} is unsupported in this program.",
            label(first)
        )
    } else {
        format!(
            "std::os::linux::{} has no safe raw Linux syscall adapter.",
            label(first)
        )
    };
    if calls.len() > 1 {
        let mut counts = BTreeMap::<&str, usize>::new();
        for op in calls {
            *counts.entry(op).or_default() += 1;
        }
        let distinct = counts.len();
        let operations = if distinct == 1 {
            "operation"
        } else {
            "operations"
        };
        let mut entries = calls
            .iter()
            .filter_map(|op| {
                counts
                    .remove(op.as_str())
                    .map(|n| format!("{} ({n})", label(op)))
            })
            .take(LIMIT)
            .collect::<Vec<_>>();
        if distinct > LIMIT {
            entries.push(format!("{} more", distinct - LIMIT));
        }
        message.push_str(&format!(
            " This file has {} direct call sites for {distinct} unsupported {operations}. Counts in order of first use are {}.",
            calls.len(), entries.join(", ")
        ));
    }
    if transfers {
        message.push_str(
            " Pipe transfers require a closed Linux entry with checked pipe creation, full-width descriptor decoding and checked F_DUPFD results for duplicates. Use a live reader and writer on distinct pipes, a literal byte count, zero flags and no splice offsets.",
        );
    }
    message.push_str(
        " The socket runtime accepts only its own descriptors and supported socket operations.",
    );
    if writes {
        message.push_str(" Its write binding requires a socket created by this runtime.");
    }
    Diagnostic::new("linux-abi", message)
}

pub(super) fn adapt(source: &mut String) -> Result<usize> {
    if !source.contains("linux") {
        return Ok(0);
    }
    let file = forward::parse(source)?;
    let mut plan = Plan::default();
    plan.discover(&file);
    if !plan.edits.is_empty()
        && plan.external_handle
        && let Some(op @ ("getsockopt_tcp_info" | "ioctl_tiocoutq")) =
            plan.unsupported.first().map(String::as_str)
    {
        let query = if op == "getsockopt_tcp_info" {
            "variable-length TCP_INFO"
        } else {
            "TIOCOUTQ output queue"
        };
        return Err(Diagnostic::new(
            "linux-socket",
            format!(
                "borrowed TCP operation {op} requires a typed {query} query unavailable in the locked adapter"
            ),
        ));
    }
    if !plan.edits.is_empty()
        && plan.external_handle
        && (source.contains("socket") || source.contains("sockopt"))
    {
        return Err(Diagnostic::new(
            "linux-socket",
            "raw descriptor access alongside Linux socket calls is unsupported. A borrowed descriptor from TcpStream or another external owner cannot be treated as an adapter-owned socket",
        ));
    }
    if !plan.edits.is_empty()
        && plan.ambiguous
        && (source.contains("socket") || source.contains("sockopt") || !plan.unsupported.is_empty())
    {
        return Err(invalid());
    }
    if let Some(first) = plan.unsupported.first() {
        return Err(missing_bindings(first, &plan.unsupported, plan.writes));
    }
    if plan.edits.is_empty() || !plan.opens_socket {
        return Ok(0);
    }
    origin::check(&file, &plan)?;
    plan.edits.sort_by_key(|r| r.start);
    for span in plan.edits.iter().rev() {
        source.replace_range(span.clone(), "::crabsden_unix");
    }
    Ok(plan.edits.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_standard_namespace_bindings_are_replaced() {
        for (binding, call) in [
            ("use std::os::linux;", "linux::socket"),
            ("use ::std::os::linux as sys;", "sys::socket"),
            ("use std::os::linux::socket as open;", "open"),
            ("use std::os::linux::{socket, bind};", "socket"),
            ("use std::os::linux::{self as host, bind};", "host::socket"),
            ("", "::std::os::linux::socket"),
        ] {
            let mut s = format!("{binding} fn main() {{ {call}(2, 1, 0); }}");
            assert_eq!(adapt(&mut s).unwrap(), 1, "{binding}");
            assert!(s.contains("::crabsden_unix::linux"));
            syn::parse_file(&s).unwrap();
        }
        for source in [
            "macro_rules! println { ($e:expr) => { stringify!($e) } } fn main(){ let _ = println!(std::os::linux::socket(2,1,0)); }",
            "use app::linux; fn f(){linux::socket();}",
            "use std::os::linux; fn f(){ other::socket(); }",
            "fn f(){let _ = \"std::os::linux::socket(2, 1, 0)\";}",
            "use std::os::linux; fn f(){linux::close(1);}",
        ] {
            let mut text = source.to_string();
            assert_eq!(adapt(&mut text).unwrap(), 0);
            assert_eq!(text, source);
        }
        let mut code = r#"use std::os::linux;
            fn f(){ let _ = linux::socket(2,2,0); println!("{}", std::process::id()); }
        "#
        .to_owned();
        assert_eq!(adapt(&mut code).unwrap(), 1);
        assert!(code.contains("std::process::id()"));
    }

    #[test]
    fn raw_operations_are_never_bound_to_the_socket_adapter() {
        for (source, operation) in [
            (
                "use std::os::linux as sys; fn f(){ sys::pipe(&mut [0u8; 8]); }",
                "pipe",
            ),
            (
                "use std::os::linux::{capset as set}; fn f(a: &[u8], b: &[u8]) { set(a,b); }",
                "capset",
            ),
            (
                "fn f(){ ::std::os::linux::gettimeofday(&mut [0;16], &mut [0;8]); }",
                "gettimeofday",
            ),
            (
                "use std::os::linux as sys; fn f(){ let a=sys::socket(2,1,0); sys::splice(a); }",
                "splice",
            ),
        ] {
            let mut text = source.to_owned();
            let error = adapt(&mut text).unwrap_err();
            assert_eq!(error.code, "linux-abi");
            assert!(error.message.contains(operation));
            assert_eq!(text, source);
        }
        for source in [
            "use local::linux; fn f() { linux::pipe(); }",
            "use std::os::linux::fs::MetadataExt; fn f() { another::pipe(); }",
            "fn f() { let _ = stringify!(std::os::linux::pipe()); }",
        ] {
            let mut text = source.to_owned();
            assert_eq!(adapt(&mut text).unwrap(), 0);
            assert_eq!(text, source);
        }
    }

    #[test]
    fn shadowed_std_and_external_descriptor_sources_fail_before_emission() {
        for extra in [
            "mod std {}",
            "use linux::write as log;",
            "use self::linux as other;",
            "fn g(){ let _ = crate::linux::write; }",
            "fn h(){mod linux {pub fn socket() {}} linux::socket();}",
            "#[cfg(test)] fn fake() {}",
            "use other::std;",
            "use app::types as std;",
            "use other::*;",
            "use std::os::fd::AsRawFd;",
            "fn f() { handle.as_raw_fd(); }",
            "macro_rules! bind { () => {mod std {}} }",
        ] {
            let mut code =
                format!("use std::os::linux; {extra} fn main() {{linux::socket(2,1,0);}}");
            assert_eq!(adapt(&mut code).unwrap_err().code, "linux-socket");
        }
    }

    #[test]
    fn variable_length_and_ioctl_queries_do_not_become_scalar_options() {
        for op in ["getsockopt_tcp_info", "ioctl_tiocoutq"] {
            let original = format!(
                "use std::os::linux; fn f(s:&std::net::TcpStream) {{linux::{op}(s.as_raw_fd(), 6, 11, &mut [0;512]);}}"
            );
            let mut source = original.clone();
            let error = adapt(&mut source).unwrap_err();
            assert_eq!(error.code, "linux-socket");
            assert!(error.message.contains(op));
            assert_eq!(source, original);
        }
    }

    #[test]
    fn borrowed_stream_descriptors_are_rejected_without_rewriting() {
        for handle in ["s.as_raw_fd()", "number!(s.as_raw_fd())"] {
            let original = format!(
                "use std::os::linux as api;
                 fn tune(s: &std::net::TcpStream) {{
                    let fd = {handle} as u32;
                    api::setsockopt_linger(fd, 1, 13, &[0; 8], 8);
                 }}"
            );
            let mut text = original.clone();
            let error = adapt(&mut text).unwrap_err();
            assert_eq!(error.code, "linux-socket");
            assert!(error.message.contains("borrowed descriptor"));
            assert_eq!(text, original);
        }
    }
}
