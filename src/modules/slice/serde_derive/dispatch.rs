//! An unresolved import might provide a blanket trait for Serialize.
//! Some recorded "members" are actually variants, concrete associated
//! functions or inherent calls with a statically known first receiver.
//! Check every use in that module on the resolved, retained declarations.
use super::super::Closure;
use super::{ModuleId, name};
use syn::{
    Expr, Item, Path, Type,
    visit::{self, Visit},
};

pub(super) fn independent(closure: &Closure, owner: &ModuleId) -> bool {
    closure
        .items
        .iter()
        .filter(|((module, _), _)| module == owner)
        .all(|(_, item)| {
            let mut check = Check {
                closure,
                subject: None,
                parameters: Vec::new(),
                independent: true,
            };
            if let Item::Impl(i) = item {
                check.subject = nominal(&i.self_ty);
            }
            if let Item::Fn(f) = item {
                for input in &f.sig.inputs {
                    if let syn::FnArg::Typed(arg) = input
                        && let syn::Pat::Ident(p) = &*arg.pat
                        && p.by_ref.is_none()
                        && p.subpat.is_none()
                        && let Some(ty) = nominal(&arg.ty)
                    {
                        check.parameters.push((p, ty));
                    }
                }
            }
            visit::visit_item(&mut check, item);
            check.independent
        })
}

fn nominal(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    if p.qself.is_some()
        || p.path.leading_colon.is_some()
        || p.path.segments.len() != 2
        || p.path.segments[0].ident != "crate"
        || p.path.segments.iter().any(|s| !s.arguments.is_none())
    {
        return None;
    }
    Some(name(&p.path.segments[1].ident))
}

struct Check<'a> {
    closure: &'a Closure,
    subject: Option<String>,
    parameters: Vec<(&'a syn::PatIdent, String)>,
    independent: bool,
}

impl Check<'_> {
    // By-value integer operations take the exact field type, so an imported
    // extension cannot win at an earlier autoref or dereference step.
    fn integer_field(&self, receiver: &Expr) -> bool {
        let Expr::Field(field) = receiver else {
            return false;
        };
        let Expr::Path(base) = &*field.base else {
            return false;
        };
        let Some(id) = base.path.get_ident() else {
            return false;
        };
        let syn::Member::Named(label) = &field.member else {
            return false;
        };
        let Some((_, ty)) = self
            .parameters
            .iter()
            .find(|(p, _)| name(&p.ident) == name(id))
        else {
            return false;
        };
        self.closure.items.values().any(|item| {
            let Item::Struct(s) = item else { return false };
            name(&s.ident) == *ty && s.generics.params.is_empty() && s.fields.iter().any(|f| {
                f.ident.as_ref().is_some_and(|key| name(key)==name(label)) &&
                matches!(&f.ty,Type::Path(p) if p.qself.is_none() && p.path.get_ident().is_some_and(|id|
                    matches!(name(id).as_str(), "i8"|"i16"|"i32"|"i64"|"i128"|"isize"|"u8"|"u16"|"u32"|"u64"|"u128"|"usize")))
            })
        })
    }

    fn associated(closure: &Closure, ty: &str, key: &str) -> bool {
        closure.items.values().any(|item| match item {
            Item::Enum(en) if name(&en.ident) == ty => {
                en.variants.iter().any(|v| name(&v.ident) == key)
            }
            Item::Impl(i)
                if i.trait_.is_none()
                    && i.generics.params.is_empty()
                    && i.generics.where_clause.is_none()
                    && nominal(&i.self_ty).as_deref() == Some(ty) =>
            {
                i.items
                    .iter()
                    .any(|it| matches!(it,syn::ImplItem::Fn(f) if name(&f.sig.ident) == key))
            }
            _ => false,
        })
    }

    fn known(&self, path: &Path) -> bool {
        let parts = path
            .segments
            .iter()
            .map(|s| name(&s.ident))
            .collect::<Vec<_>>();
        match parts.as_slice() {
            [_] => true,
            [root, module, ty]
                if path.leading_colon.is_some()
                    && root == "std"
                    && module == "io"
                    && ty == "Error" =>
            {
                true
            }
            [root, _] if root == "crate" => true,
            [root, ty, key] if root == "crate" => Self::associated(self.closure, ty, key),
            [root, key] if root == "Self" => self
                .subject
                .as_deref()
                .is_some_and(|ty| Self::associated(self.closure, ty, key)),
            _ => false,
        }
    }
}

// Digest::new is an associated function. For modules importing Digest,
// require a known constructor for each use, including function pointers.
pub(super) fn constructors(closure: &Closure, owner: &ModuleId) -> bool {
    struct Constructors<'a>(&'a Closure, bool);
    impl Visit<'_> for Constructors<'_> {
        fn visit_path(&mut self, path: &Path) {
            if path
                .segments
                .last()
                .is_some_and(|s| name(&s.ident) == "new")
            {
                let parts = path
                    .segments
                    .iter()
                    .map(|s| name(&s.ident))
                    .collect::<Vec<_>>();
                self.1 &= match parts.as_slice() {
                    [ty, _] if ty == "Vec" => path.leading_colon.is_none(),
                    [root, ty, _] if root == "zip" && ty == "ZipArchive" => {
                        self.0.zip
                            && path.leading_colon.is_some()
                            && path.segments.iter().all(|s| s.arguments.is_none())
                    }
                    [root, ty, _] if root == "crate" => Check::associated(self.0, ty, "new"),
                    [root, module, ty, _] => {
                        path.leading_colon.is_some()
                            && root == "std"
                            && matches!(
                                (module.as_str(), ty.as_str()),
                                ("collections", "BTreeMap" | "BTreeSet")
                                    | ("path", "Path")
                                    | ("vec", "Vec")
                            )
                    }
                    _ => false,
                };
            }
            visit::visit_path(self, path);
        }
        fn visit_expr_method_call(&mut self, m: &syn::ExprMethodCall) {
            self.1 &= name(&m.method) != "new";
            visit::visit_expr_method_call(self, m);
        }
        // The resolver leaves the standard prelude spelling unqualified.
        // Exclude other type bindings which can retain that spelling.
        fn visit_type_param(&mut self, p: &syn::TypeParam) {
            self.1 &= name(&p.ident) != "Vec";
            visit::visit_type_param(self, p);
        }
        fn visit_stmt(&mut self, stmt: &syn::Stmt) {
            if let syn::Stmt::Item(item) = stmt {
                self.1 &= !crate::forward::defined_names(item)
                    .iter()
                    .any(|id| id == "Vec");
            }
            visit::visit_stmt(self, stmt);
        }
        fn visit_macro(&mut self, m: &syn::Macro) {
            self.1 &= !m.tokens.to_string().contains("new");
        }
        fn visit_qself(&mut self, _: &syn::QSelf) {
            self.1 = false;
        }
    }
    let mut check = Constructors(closure, true);
    for ((module, _), item) in &closure.items {
        if module == owner {
            check.visit_item(item);
        }
    }
    check.1
}

fn literal_parse(expr: &syn::ExprMethodCall) -> bool {
    expr.method == "parse"
        && matches!(expr.receiver.as_ref(),Expr::Lit(x) if matches!(x.lit,syn::Lit::Str(_)))
}

impl<'ast> Visit<'ast> for Check<'_> {
    fn visit_path(&mut self, p: &'ast Path) {
        self.independent &= self.known(p);
        visit::visit_path(self, p);
    }
    fn visit_qself(&mut self, _: &'ast syn::QSelf) {
        self.independent = false;
    }
    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        self.independent &= literal_parse(m)
            || (m.method == "unwrap"
                && matches!(m.receiver.as_ref(),Expr::MethodCall(inner) if literal_parse(inner)))
            || (matches!(
                name(&m.method).as_str(),
                "saturating_add" | "saturating_sub" | "saturating_mul"
            ) && self.integer_field(&m.receiver));
        visit::visit_expr_method_call(self, m);
    }
    fn visit_pat_ident(&mut self, p: &'ast syn::PatIdent) {
        // Any rebinding, even in a sibling closure, invalidates the parameter
        // evidence for this function. Do not guess its lexical lifetime.
        if self
            .parameters
            .iter()
            .any(|(arg, _)| name(&arg.ident) == name(&p.ident) && !std::ptr::eq(*arg, p))
        {
            self.independent = false;
        }
        visit::visit_pat_ident(self, p);
    }
    fn visit_macro(&mut self, _: &'ast syn::Macro) {
        self.independent = false;
    }
    fn visit_item(&mut self, _: &'ast Item) {
        // A nested item can introduce new bindings, including another Self.
        self.independent = false;
    }
}
