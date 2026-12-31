//! A generic Linux write/close must not silently become a socket-only
//! operation. Require a closed chain of immutable descriptor origins.
use super::{Plan, invalid};
use crate::{Result, forward::name};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    Expr, ExprCall, FnArg, Item, Member, Pat, Type, Visibility,
    visit::{self, Visit},
};

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum Origin {
    Created,
    Parameter(String, usize),
    Field(String, String),
    Record(String),
    Literal,
    Unknown,
}

fn simple_type(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    p.qself.is_none().then(|| p.path.get_ident().map(name))?
}

fn plain(pat: &Pat) -> Option<String> {
    let Pat::Ident(i) = pat else { return None };
    (i.by_ref.is_none() && i.mutability.is_none() && i.subpat.is_none()).then(|| name(&i.ident))
}

#[derive(Default)]
struct Flow {
    // All incoming edges must be justified, including rarely taken paths.
    inputs: BTreeMap<Origin, Vec<Origin>>,
    needed: Vec<Origin>,
    escaped: BTreeSet<String>,
    other_fields: BTreeSet<String>,
    locals: BTreeMap<String, (Origin, usize)>,
    end: usize,
    opaque: bool,
    invalid: bool,
}

struct Scan<'a> {
    plan: &'a Plan,
    flow: Flow,
}

impl Scan<'_> {
    fn bind(&mut self, id: String, origin: Origin) {
        let f = &mut self.flow;
        // A same-named local or closure could divert a helper call.
        f.escaped.insert(id.clone());
        // Never restore a guessed binding after shadowing.
        let origin = if f.locals.contains_key(&id) {
            Origin::Unknown
        } else {
            origin
        };
        f.locals.insert(id, (origin, f.end));
    }

    fn source(&self, expr: &Expr) -> Origin {
        match expr {
            Expr::Paren(p) => self.source(&p.expr),
            Expr::Cast(c) => match self.source(&c.expr) {
                Origin::Literal => Origin::Literal,
                value if simple_type(&c.ty).as_deref() == Some("u32") => value,
                _ => Origin::Unknown,
            },
            Expr::Unary(u) if matches!(self.source(&u.expr), Origin::Literal) => Origin::Literal,
            Expr::Lit(_) => Origin::Literal,
            Expr::Path(p) if p.qself.is_none() => p
                .path
                .get_ident()
                .and_then(|i| self.flow.locals.get(&name(i)))
                .filter(|(_, end)| p.path.segments[0].ident.span().byte_range().start < *end)
                .map_or(Origin::Unknown, |(value, _)| value.clone()),
            Expr::Call(c)
                if matches!(&*c.func, Expr::Path(p) if p.qself.is_none()
                && matches!(self.plan.operation(&p.path).as_deref(), Some("socket" | "accept" | "accept4_no_address"))) =>
            {
                Origin::Created
            }
            Expr::Struct(s) => s
                .path
                .get_ident()
                .map_or(Origin::Unknown, |id| Origin::Record(name(id))),
            Expr::Field(f) => match (&f.member, self.source(&f.base)) {
                (Member::Named(id), Origin::Record(record)) => Origin::Field(record, name(id)),
                _ => Origin::Unknown,
            },
            _ => Origin::Unknown,
        }
    }

    fn input(&mut self, key: Origin, value: &Expr) {
        let value = self.source(value);
        self.flow.inputs.entry(key).or_default().push(value);
    }

    // A direct field argument or immutable initializer reads its value.
    // Treat other uses as potential mutation through a borrow or method.
    fn read(&mut self, value: &Expr) {
        if let Expr::Field(field) = value {
            self.visit_expr(&field.base);
        } else {
            self.visit_expr(value);
        }
    }
}

impl<'ast> Visit<'ast> for Scan<'_> {
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        self.flow.locals.clear();
        self.flow.end = f.block.brace_token.span.close().byte_range().start;
        for (index, arg) in f.sig.inputs.iter().enumerate() {
            if matches!(f.vis, Visibility::Inherited)
                && f.sig.generics.params.is_empty()
                && let FnArg::Typed(p) = arg
                && let Some(id) = plain(&p.pat)
                && let Some(ty) = simple_type(&p.ty)
            {
                let source = if matches!(ty.as_str(), "isize" | "u32") {
                    Origin::Parameter(name(&f.sig.ident), index)
                } else {
                    Origin::Record(ty)
                };
                self.bind(id, source);
            } else {
                self.visit_fn_arg(arg);
            }
        }
        self.visit_block(&f.block);
        self.flow.locals.clear();
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        let previous = self.flow.end;
        self.flow.end = block.brace_token.span.close().byte_range().start;
        visit::visit_block(self, block);
        self.flow.end = previous;
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        let pat = match &local.pat {
            Pat::Type(t) => &*t.pat,
            other => other,
        };
        if local.attrs.is_empty()
            && let Some(id) = plain(pat)
            && let Some(init) = &local.init
            && init.diverge.is_none()
        {
            let origin = self.source(&init.expr);
            self.read(&init.expr);
            self.bind(id, origin);
        } else {
            visit::visit_local(self, local);
        }
    }

    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        self.bind(name(&pat.ident), Origin::Unknown);
        visit::visit_pat_ident(self, pat);
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        let Expr::Path(p) = &*call.func else {
            return visit::visit_expr_call(self, call);
        };
        if p.qself.is_some() {
            return visit::visit_expr_call(self, call);
        }
        if let Some(op) = self.plan.operation(&p.path) {
            if op != "socket" {
                let source = call
                    .args
                    .first()
                    .map_or(Origin::Unknown, |e| self.source(e));
                self.flow.invalid |= matches!(source, Origin::Literal);
                if matches!(op.as_str(), "write" | "close") {
                    self.flow.needed.push(source);
                }
            }
        } else if let Some(id) = p.path.get_ident() {
            for (index, value) in call.args.iter().enumerate() {
                self.input(Origin::Parameter(name(id), index), value);
            }
        } else {
            self.visit_expr_path(p);
        }
        for arg in &call.args {
            self.read(arg);
        }
    }

    fn visit_expr_path(&mut self, p: &'ast syn::ExprPath) {
        self.flow.invalid |= self.plan.operation(&p.path).is_some()
            || p.path.segments.first().is_some_and(|s| {
                let id = name(&s.ident);
                self.plan.modules.contains(&id) || self.plan.members.contains_key(&id)
            });
        if let Some(last) = p.path.segments.last() {
            self.flow.escaped.insert(name(&last.ident));
        }
        visit::visit_expr_path(self, p);
    }

    fn visit_expr_struct(&mut self, s: &'ast syn::ExprStruct) {
        if let Some(id) = s.path.get_ident() {
            for field in &s.fields {
                if let Member::Named(member) = &field.member {
                    self.input(Origin::Field(name(id), name(member)), &field.expr);
                }
            }
        } else {
            self.flow.opaque = true;
        }
        visit::visit_expr_struct(self, s);
    }

    fn visit_expr_field(&mut self, f: &'ast syn::ExprField) {
        if let Member::Named(id) = &f.member {
            self.flow.other_fields.insert(name(id));
        }
        visit::visit_expr_field(self, f);
    }

    fn visit_pat_struct(&mut self, _: &'ast syn::PatStruct) {
        self.flow.opaque = true;
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        self.flow.opaque = true;
        let mut pending = vec![m.tokens.clone()];
        while let Some(stream) = pending.pop() {
            for token in stream {
                match token {
                    proc_macro2::TokenTree::Group(g) => pending.push(g.stream()),
                    proc_macro2::TokenTree::Ident(i) => {
                        let id = name(&i);
                        self.flow.invalid |= matches!(id.as_str(), "write" | "close")
                            || self.plan.members.contains_key(&id);
                    }
                    _ => {}
                }
            }
        }
    }
}

pub(super) fn check(file: &syn::File, plan: &Plan) -> Result<()> {
    let mut scan = Scan {
        plan,
        flow: Flow::default(),
    };
    scan.visit_file(file);
    let mut flow = scan.flow;
    if flow.invalid {
        return Err(invalid());
    }
    if flow.needed.is_empty() {
        return Ok(());
    }
    if flow.opaque {
        return Err(invalid());
    }
    let mut allowed = BTreeSet::new();
    for item in &file.items {
        match item {
            Item::Struct(s)
                if matches!(s.vis, Visibility::Inherited) && s.generics.params.is_empty() =>
            {
                for attr in &s.attrs {
                    if attr.path().is_ident("doc") {
                        continue;
                    }
                    if !attr.path().is_ident("derive") {
                        return Err(invalid());
                    }
                    attr.parse_nested_meta(|m| {
                        if m.path.is_ident("Copy") || m.path.is_ident("Clone") {
                            Ok(())
                        } else {
                            Err(m.error("unsupported descriptor record derive"))
                        }
                    })
                    .map_err(|_| invalid())?;
                }
                for field in &s.fields {
                    if let Some(id) = &field.ident
                        && matches!(field.vis, Visibility::Inherited)
                        && simple_type(&field.ty).as_deref() == Some("u32")
                    {
                        allowed.insert(Origin::Field(name(&s.ident), name(id)));
                    }
                }
            }
            Item::Use(_) | Item::Fn(_) | Item::Const(_) => {}
            _ => return Err(invalid()),
        }
    }
    // A missing producer, an escaped helper, or a cycle is never evidence.
    let mut known = BTreeSet::from([Origin::Created]);
    for _ in 0..64 {
        let before = known.len();
        flow.inputs.retain(|key, values| {
            let eligible = match key {
                Origin::Parameter(f, _) => !flow.escaped.contains(f),
                Origin::Field(_, id) => allowed.contains(key) && !flow.other_fields.contains(id),
                _ => false,
            };
            if eligible && values.iter().all(|v| known.contains(v)) {
                known.insert(key.clone());
                false
            } else {
                true
            }
        });
        if before == known.len() {
            break;
        }
    }
    flow.needed
        .iter()
        .all(|v| known.contains(v))
        .then_some(())
        .ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::super::adapt;

    fn admitted(code: &str) -> bool {
        let mut text =
            format!("use std::os::linux as sys; fn marker() {{ sys::socket(2, 1, 0); }} {code}");
        match adapt(&mut text) {
            Ok(count) => count != 0,
            Err(e) => {
                assert_eq!(e.code, "linux-socket");
                false
            }
        }
    }

    #[test]
    fn follows_aliases_immutable_values_and_all_helper_calls() {
        let helper = "use std::os::linux::{socket as create, write as emit};
            fn send(fd: u32) { emit(fd, b\"\" ); }
            fn push(v: isize) { let a: u32 = v as u32; send(a); }
            fn entry() { push(create(2,1,6)); push(sys::accept4_no_address(create(2,1,0) as u32,0,0,0)); }";
        assert!(admitted(helper));
        for additional in [
            "fn bad(){ push(1); }",
            "fn bad(){ let pass = send; pass(1); }",
            "fn bad(){ let send = |_:u32| (); send(sys::socket(2,1,0) as u32); }",
            "fn bad(){ let pass = emit; pass(1,b\"\"); }",
            "fn bad(){ let ctor = create; }",
            "fn bad(){ push(external::descriptor()); }",
            "fn bad(){ let a=sys::socket(2,1,0); let a=1; push(a); }",
            "fn bad(){ let mut d=sys::socket(2,1,0); d=1; push(d); }",
        ] {
            assert!(!admitted(&format!("{helper} {additional}")), "{additional}");
        }
    }

    #[test]
    fn private_fields_require_every_construction_and_no_mutation() {
        let record = "#[derive(Clone,Copy)] struct Link { number:u32 }
            fn link(raw:isize)->Link { let number=raw as u32; Link {number} }
            fn finish(p:Link) { sys::close(p.number); }
            fn entry(){ finish(link(sys::socket(2,2,0))); }";
        assert!(admitted(record));
        for additional in [
            "fn bad(){finish(Link {number:1});}",
            "fn bad(){let number=2; finish(Link {number});}",
            "fn bad(){finish(link(2));}",
            "fn bad(mut v:Link){v.number=1;finish(v);}",
            "fn bad(mut v:Link){v.number.clone_from(&1);finish(v);}",
            "fn bad(mut v:Link){let Link{ref mut number}=v; *number=1;finish(v);}",
        ] {
            assert!(!admitted(&format!("{record} {additional}")), "{additional}");
        }
        assert!(!admitted(&record.replace("Clone,Copy", "Default")));
    }

    #[test]
    fn rejects_external_descriptors_and_opaque_calls() {
        for code in [
            "fn f(){sys::write(1,b\"\");}",
            "fn f(){sys::close(2);}",
            "fn f(){sys::listen((-1i32) as u32,1);}",
            "fn f(){let fd=0; sys::bind(fd,None,0);}",
            "pub fn f(fd:u32){sys::write(fd,b\"\");}",
            "fn f(fd:u32){f(fd); sys::close(fd);}",
            "fn f(){let fd=external::number(); sys::close(fd);}",
            "fn f(){let fd=sys::socket(2,2,0) as u32; let cb=|fd|sys::close(fd);cb(1);}",
            "fn f(){let fd=sys::socket(2,2,0) as u32; sys::close(fd+1);}",
            "macro_rules! run {()=>{sys::write(1,b\"\")}} fn f(){run!();}",
            "use std::os::linux::close as stop; fn f(){dispatch!(stop,1);}",
        ] {
            assert!(!admitted(code), "{code}");
        }
    }
}
