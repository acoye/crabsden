//! A child is an owned, opaque host resource. Restrict its use to a local
//! binding created by a resolved Command chain and consumed through the
//! supported Child API. No file descriptors or fields cross this boundary.
use super::{Visit, name, parse_quote, visit};
use syn::{Expr, Pat, Stmt};

fn command(mut expr: &Expr) -> bool {
    while let Expr::MethodCall(m) = expr {
        let arity = match name(&m.method).as_str() {
            "arg" | "args" | "env_remove" | "current_dir" | "stdin" | "stdout" | "stderr" => 1,
            "env" => 2,
            "env_clear" => 0,
            _ => return false,
        };
        if m.turbofish.is_some() || m.args.len() != arity {
            return false;
        }
        expr = &m.receiver;
    }
    matches!(expr,Expr::Call(c) if c.args.len() == 1 &&
        matches!(&*c.func,Expr::Path(p) if p.qself.is_none() &&
            p.path == parse_quote!(::std::process::Command::new)))
}

pub(super) fn spawn(m: &syn::ExprMethodCall) -> bool {
    name(&m.method) == "spawn" && m.turbofish.is_none() && m.args.is_empty() && command(&m.receiver)
}

// Match a fallible spawn whose success cannot be replaced with another
// value. The error branch may return a fallback from the enclosing function.
fn local_spawn(init: &syn::LocalInit) -> bool {
    if init.diverge.is_some() {
        return false;
    }
    let source = match &*init.expr {
        Expr::Try(t) => &*t.expr,
        Expr::MethodCall(m)
            if m.turbofish.is_none()
                && ((m.method == "unwrap" && m.args.is_empty())
                    || (m.method == "expect" && m.args.len() == 1)) =>
        {
            &*m.receiver
        }
        Expr::Match(m)
            if m.arms.len() == 2
                && m.arms
                    .iter()
                    .all(|a| a.attrs.is_empty() && a.guard.is_none()) =>
        {
            let Some(success) = m
                .arms
                .iter()
                .find(|arm| matches!(&arm.pat,Pat::TupleStruct(p) if p.path.is_ident("Ok")))
            else {
                return false;
            };
            let Pat::TupleStruct(pat) = &success.pat else {
                return false;
            };
            if pat.elems.len() != 1 || pat.qself.is_some() {
                return false;
            }
            let Pat::Ident(id) = &pat.elems[0] else {
                return false;
            };
            if id.by_ref.is_some() || id.subpat.is_some() ||
                !matches!(&*success.body,Expr::Path(p) if p.qself.is_none() && p.path.is_ident(&id.ident)) ||
                !m.arms.iter().any(|arm| matches!(&arm.pat,Pat::TupleStruct(p) if p.qself.is_none() && p.path.is_ident("Err")
                   && p.elems.len() == 1 && matches!(&p.elems[0],Pat::Wild(_) | Pat::Ident(_)))
                   && matches!(&*arm.body,Expr::Return(_))) {
                return false;
            }
            &*m.expr
        }
        _ => return false,
    };
    matches!(source, Expr::MethodCall(m) if spawn(m))
}

#[derive(Default)]
struct Usage {
    bindings: usize,
    waited: bool,
    invalid: bool,
}

struct Review<'a> {
    binding: &'a syn::Ident,
    usage: Usage,
    deferred: bool,
}
impl Visit<'_> for Review<'_> {
    fn visit_expr_closure(&mut self, expr: &syn::ExprClosure) {
        let prior = std::mem::replace(&mut self.deferred, true);
        visit::visit_expr_closure(self, expr);
        self.deferred = prior;
    }

    fn visit_expr_async(&mut self, expr: &syn::ExprAsync) {
        let prior = std::mem::replace(&mut self.deferred, true);
        visit::visit_expr_async(self, expr);
        self.deferred = prior;
    }

    fn visit_pat_ident(&mut self, pat: &syn::PatIdent) {
        self.usage.bindings += usize::from(name(&pat.ident) == name(self.binding));
        visit::visit_pat_ident(self, pat);
    }

    fn visit_expr_path(&mut self, p: &syn::ExprPath) {
        // Direct receivers of approved methods are handled separately.
        self.usage.invalid |= p
            .path
            .get_ident()
            .is_some_and(|id| name(id) == name(self.binding));
        visit::visit_expr_path(self, p);
    }

    fn visit_expr_method_call(&mut self, m: &syn::ExprMethodCall) {
        if matches!(&*m.receiver,Expr::Path(p) if p.qself.is_none() && p.path.is_ident(self.binding))
        {
            self.usage.invalid |= self.deferred || m.turbofish.is_some() || !m.args.is_empty();
            match name(&m.method).as_str() {
                "wait" | "wait_with_output" => self.usage.waited = true,
                "try_wait" | "kill" | "id" => {}
                _ => self.usage.invalid = true,
            }
            return;
        }
        visit::visit_expr_method_call(self, m);
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        if let Ok(Some(format)) = crate::forward::validate::format_arguments(mac) {
            self.usage.invalid |= format.captures.contains(&name(self.binding));
            for expr in &format.expressions {
                self.visit_expr(expr);
            }
        }
        // Do not infer use or ownership through opaque macro tokens.
        let mut work = vec![mac.tokens.clone()];
        while let Some(stream) = work.pop() {
            for token in stream {
                match token {
                    proc_macro2::TokenTree::Group(g) => work.push(g.stream()),
                    proc_macro2::TokenTree::Ident(id) if name(&id) == name(self.binding) => {
                        self.usage.invalid = true
                    }
                    _ => {}
                }
            }
        }
    }
}

pub(super) fn checked(sig: &syn::Signature, block: &syn::Block, count: usize) -> bool {
    // Limit the cost of the per-binding shadowing and use checks.
    if count > 32 {
        return false;
    }
    let mut matched = 0;
    for stmt in &block.stmts {
        let Stmt::Local(local) = stmt else {
            continue;
        };
        let Pat::Ident(binding) = &local.pat else {
            continue;
        };
        if binding.by_ref.is_some()
            || binding.subpat.is_some()
            || !local.init.as_ref().is_some_and(local_spawn)
        {
            continue;
        }
        let mut review = Review {
            binding: &binding.ident,
            usage: Usage::default(),
            deferred: false,
        };
        review.visit_signature(sig);
        review.visit_block(block);
        let usage = review.usage;
        if usage.invalid || !usage.waited || usage.bindings != 1 {
            return false;
        }
        matched += 1;
    }
    matched == count
}
