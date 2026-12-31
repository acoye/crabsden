//! A subscription changes the mask inherited by all later workers. Require a
//! closed native entry point whose thread starts are visible to threads::adapt.
use crate::{
    Diagnostic, Result,
    forward::{self, name},
};
use syn::{
    Expr, Item, UseTree, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

pub(super) const OBLIGATION: &str = "Signal subscriptions permanently block the requested signals with pthread_sigmask before translated workers inherit the mask. Later subscriptions fail after the first launch attempt. The Unix adapter uses sigwait and returns x86-64 Linux signal numbers. Review foreign threads, inherited dispositions, ignored signals, pending delivery, coalescing and wait errors on the host. There is no signalfd, descriptor exhaustion check or verification of the Linux I/O log.";

fn unsupported() -> Diagnostic {
    Diagnostic::new(
        "signals",
        "expected a standalone native binary with direct private std::signal imports, nonempty subscription arrays and visible standard thread launches",
    )
}

fn import(item: &Item) -> Option<&UseTree> {
    let Item::Use(u) = item else { return None };
    let UseTree::Path(root) = &u.tree else {
        return None;
    };
    let UseTree::Path(module) = &*root.tree else {
        return None;
    };
    (name(&root.ident) == "std" && name(&module.ident) == "signal").then_some(&module.tree)
}

fn supported(tree: &UseTree) -> bool {
    match tree {
        UseTree::Group(g) => !g.items.is_empty() && g.items.iter().all(supported),
        UseTree::Name(n) => matches!(name(&n.ident).as_str(), "Signal" | "Signals"),
        _ => false,
    }
}

#[derive(Default)]
struct Guard {
    unsupported: bool,
}

impl<'a> Visit<'a> for Guard {
    fn visit_attribute(&mut self, a: &'a syn::Attribute) {
        self.unsupported |= !a.path().is_ident("doc");
    }

    fn visit_stmt(&mut self, s: &'a syn::Stmt) {
        if matches!(s, syn::Stmt::Item(_)) {
            self.unsupported = true;
        } else {
            visit::visit_stmt(self, s);
        }
    }

    fn visit_macro(&mut self, m: &'a syn::Macro) {
        // No opaque expansions which could start workers or introduce aliases.
        self.unsupported |= !m.path.get_ident().is_some_and(|id| {
            matches!(
                name(id).as_str(),
                "print" | "println" | "eprint" | "eprintln"
            )
        }) || syn::parse2::<syn::LitStr>(m.tokens.clone()).is_err();
    }

    fn visit_expr_call(&mut self, call: &'a syn::ExprCall) {
        if *call.func == parse_quote!(Signals::new) {
            self.unsupported |= call.args.len() != 1
                || !matches!(&call.args[0], Expr::Reference(r) if r.mutability.is_none()
                    && matches!(&*r.expr, Expr::Array(a) if !a.elems.is_empty()));
            for arg in &call.args {
                self.visit_expr(arg);
            }
            return;
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_path(&mut self, path: &'a syn::Path) {
        // Do not leak the constructor as a value, or allow a worker through
        // a relative module path or an unwrapped Builder.
        for (i, segment) in path.segments.iter().enumerate() {
            match name(&segment.ident).as_str() {
                "Signals" | "Builder" => self.unsupported = true,
                "thread" => {
                    self.unsupported |= !(i == 0 && path.leading_colon.is_none()
                        || i == 1 && name(&path.segments[0].ident) == "std")
                }
                _ => {}
            }
        }
        visit::visit_path(self, path);
    }
}

pub(super) fn adapt(rust: &mut String, standalone: bool) -> Result<usize> {
    if !rust.contains("signal") {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    if !file.items.iter().any(|i| import(i).is_some()) {
        return Ok(0);
    }
    if !standalone {
        return Err(unsupported());
    }
    let mut guard = Guard::default();
    let mut edits = Vec::new();
    for item in &file.items {
        match item {
            Item::Use(_)
                if *item
                    == parse_quote!(
                        use std::thread;
                    ) => {}
            Item::Use(u) if u.attrs.is_empty() && matches!(u.vis, syn::Visibility::Inherited) => {
                let tree = import(item)
                    .filter(|tree| supported(tree))
                    .ok_or_else(unsupported)?;
                let start = u
                    .leading_colon
                    .map_or(u.tree.span(), |colon| colon.span())
                    .byte_range()
                    .start;
                let end = tree.span().byte_range().start;
                edits.push(start..end);
            }
            Item::Fn(f)
                if f.sig.generics.params.is_empty()
                    && !matches!(
                        name(&f.sig.ident).as_str(),
                        "std" | "thread" | "print" | "println" | "eprint" | "eprintln"
                    ) => {}
            _ => return Err(unsupported()),
        }
    }
    guard.visit_file(&file);
    if guard.unsupported {
        return Err(unsupported());
    }
    for range in edits.iter().rev() {
        rust.replace_range(range.clone(), "::crabsden_unix::signal::");
    }
    Ok(edits.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "use std::signal::{Signal, Signals}; use std::thread; fn main() {
        let _ = Signals::new(&[Signal::Quit]); thread::spawn_detached(|| {});
    }";

    #[test]
    fn resolves_private_imports_only() {
        let mut rust = ENTRY.replace(
            "use std::signal::{Signal, Signals};",
            "use ::std::signal::Signal; use std::signal::Signals;",
        );
        assert_eq!(adapt(&mut rust, true).unwrap(), 2);
        assert_eq!(rust.matches("::crabsden_unix::signal::").count(), 2);
        forward::parse(&rust).unwrap();
        let mut custom = ENTRY.replace("std::signal", "local::signal");
        let before = custom.clone();
        assert_eq!(adapt(&mut custom, true).unwrap(), 0);
        assert_eq!(custom, before);
    }

    #[test]
    fn rejects_shadowing_opaque_launches_and_unsupported_sets() {
        assert!(adapt(&mut ENTRY.to_owned(), false).is_err());
        for mut source in [
            format!("mod std {{ }} {ENTRY}"),
            format!("fn thread() {{}} {ENTRY}"),
            format!("use another::*; {ENTRY}"),
            format!("#[cfg(unix)] {ENTRY}"),
            ENTRY.replace("use std::signal", "pub use std::signal"),
            ENTRY.replace("{Signal, Signals}", "*"),
            ENTRY.replace("{Signal, Signals}", "Signals as List"),
            ENTRY.replace("Signal::Quit", ""),
            ENTRY.replace("&[Signal::Quit]", "runtime_mask"),
            ENTRY.replace("Signals::new(&[Signal::Quit])", "Signals::new"),
            ENTRY.replace("thread::spawn_detached", "crate::thread::spawn"),
            ENTRY.replace("thread::spawn_detached", "thread::Builder::new().spawn"),
            ENTRY.replace("thread::spawn_detached", "hidden!(thread::spawn); run"),
            ENTRY.replace("thread::spawn_detached", "use other::thread; thread::spawn"),
        ] {
            let before = source.clone();
            assert!(adapt(&mut source, true).is_err(), "{source}");
            assert_eq!(source, before);
        }
    }
}
