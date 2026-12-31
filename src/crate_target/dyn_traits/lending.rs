//! A single private consumer of a boxed lending trait. Keep the allocation
//! and per-call dynamic dispatch. The blanket impl must prove the original
//! associated type equality at every borrow lifetime.
use super::{Edit, forward, ordinary, scalar};
use syn::{
    Expr, FnArg, GenericArgument, Ident, ImplItem, Item, ItemFn, Pat, PathArguments, Type,
    TypeParamBound,
    spanned::Spanned,
    visit::{self, Visit},
};

struct Loan<'a> {
    object: &'a syn::TypeTraitObject,
    owner: &'a Ident,
    source: &'a Ident,
    associated: &'a Ident,
    value: &'a Ident,
}

fn loan(f: &ItemFn) -> Option<Loan<'_>> {
    if !matches!(f.vis, syn::Visibility::Inherited)
        || !ordinary(&f.sig)
        || !scalar(&f.sig.output)
        || f.sig.inputs.len() != 1
        || !f.attrs.iter().all(|a| a.path().is_ident("doc"))
    {
        return None;
    }
    let FnArg::Typed(arg) = f.sig.inputs.first()? else {
        return None;
    };
    let Pat::Ident(owner) = &*arg.pat else {
        return None;
    };
    if owner.mutability.is_none()
        || owner.by_ref.is_some()
        || owner.subpat.is_some()
        || !owner.attrs.is_empty()
        || !arg.attrs.is_empty()
    {
        return None;
    }
    let Type::Path(path) = &*arg.ty else {
        return None;
    };
    let PathArguments::AngleBracketed(boxed) = &path.path.segments.first()?.arguments else {
        return None;
    };
    let GenericArgument::Type(Type::TraitObject(object)) = boxed.args.first()? else {
        return None;
    };
    let TypeParamBound::Trait(bound) = object.bounds.first()? else {
        return None;
    };
    let syn::GenericParam::Lifetime(param) = bound.lifetimes.as_ref()?.lifetimes.first()? else {
        return None;
    };
    let lifetime = &param.lifetime;
    if lifetime.ident == "static" || lifetime.ident == "_" {
        return None;
    }
    let segment = bound.path.segments.first()?;
    let source = &segment.ident;
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    let GenericArgument::AssocType(eq) = args.args.first()? else {
        return None;
    };
    let associated = &eq.ident;
    let Type::Path(rhs) = &eq.ty else { return None };
    let value = &rhs.path.segments.first()?.ident;
    // Compare the entire type, including every lifetime occurrence. Never
    // discard a second bound, qualification, lifetime or allocator.
    let expected = syn::parse2::<Type>(quote::quote!(
        Box<dyn for<#lifetime> #source<#associated<#lifetime> = #value<#lifetime>>>
    ))
    .ok()?;
    if *arg.ty != expected {
        return None;
    }
    Some(Loan {
        object,
        owner: &owner.ident,
        source,
        associated,
        value,
    })
}

// The associated type and the returned view must use the borrow lifetime.
// Check the local impl's own family, leaving its equality to the requested
// family to rustc at each coercion to Box<dyn Bridge>.
fn borrowing(ty: &syn::ImplItemType, sig: &syn::Signature) -> Option<bool> {
    let syn::GenericParam::Lifetime(param) = ty.generics.params.first()? else {
        return None;
    };
    let family = &param.lifetime;
    let Type::Path(rhs) = &ty.ty else { return None };
    let view = &rhs.path.segments.first()?.ident;
    let assoc = &ty.ident;
    let method = &sig.ident;
    let borrow = sig.receiver()?.reference.as_ref()?.1.as_ref()?;
    let expected = syn::parse2::<syn::ImplItemType>(quote::quote!(
        type #assoc<#family> = #view<#family>;
    ))
    .ok()?;
    let signature = syn::parse2::<syn::Signature>(quote::quote!(
        fn #method<#borrow>(&#borrow mut self) -> Option<#view<#borrow>>
    ))
    .ok()?;
    Some(ty == &expected && sig == &signature)
}

// Require a local receiver declaration as evidence of method syntax. Rustc
// checks the declaration against the imported trait and checks the forwarding
// call for *every* implementor, independently of this particular witness.
fn witness(file: &syn::File, loan: &Loan<'_>, method: &Ident) -> bool {
    file.items.iter().any(|item| {
        let Item::Impl(i) = item else { return false };
        let Some((None, path, _)) = &i.trait_ else {
            return false;
        };
        if !path.is_ident(loan.source) || !i.attrs.is_empty() || i.unsafety.is_some() {
            return false;
        }
        let [ImplItem::Type(ty), ImplItem::Fn(f)] = i.items.as_slice() else {
            return false;
        };
        ty.ident == *loan.associated
            && f.attrs.is_empty()
            && f.sig.ident == *method
            && borrowing(ty, &f.sig) == Some(true)
    })
}

#[derive(Default)]
struct Scope {
    objects: usize,
    opaque: bool,
}

impl Visit<'_> for Scope {
    fn visit_type_trait_object(&mut self, obj: &syn::TypeTraitObject) {
        self.objects += 1;
        visit::visit_type_trait_object(self, obj);
    }

    fn visit_item(&mut self, item: &Item) {
        self.opaque |= matches!(item, Item::Mod(_) | Item::Macro(_) | Item::Verbatim(_))
            || forward::defined_names(item)
                .iter()
                .any(|id| matches!(id.as_str(), "Box" | "Option" | "core" | "std"));
        visit::visit_item(self, item);
    }

    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.opaque = true;
    }

    fn visit_attribute(&mut self, attr: &syn::Attribute) {
        self.opaque |= matches!(
            attr.path().get_ident().map(forward::name).as_deref(),
            Some("no_implicit_prelude" | "cfg" | "cfg_attr" | "macro_use")
        );
    }
}

struct Uses<'a> {
    owner: &'a Ident,
    name: String,
    method: Option<Ident>,
    opaque: bool,
}

impl Visit<'_> for Uses<'_> {
    fn visit_expr_method_call(&mut self, expr: &syn::ExprMethodCall) {
        if let Expr::Path(p) = &*expr.receiver
            && p.path.is_ident(self.owner)
            && p.qself.is_none()
            && p.attrs.is_empty()
            && expr.attrs.is_empty()
            && expr.turbofish.is_none()
            && expr.args.is_empty()
        {
            self.opaque |= self.method.get_or_insert_with(|| expr.method.clone()) != &expr.method;
        } else {
            visit::visit_expr_method_call(self, expr);
        }
    }

    // Reject escaping references, rebinding, type inspection, nested items
    // and opaque uses. Only a direct zero-argument borrow can touch the box.
    fn visit_ident(&mut self, id: &Ident) {
        self.opaque |= forward::name(id) == self.name;
    }

    fn visit_item(&mut self, _: &Item) {
        self.opaque = true;
    }

    fn visit_macro(&mut self, _: &syn::Macro) {
        self.opaque = true;
    }
}

pub(super) fn bridge(file: &syn::File) -> Option<(Vec<Edit>, String)> {
    let mut scope = Scope::default();
    scope.visit_file(file);
    if scope.opaque || scope.objects != 1 {
        return None;
    }
    let (f, loan) = file.items.iter().find_map(|i| {
        let Item::Fn(f) = i else { return None };
        Some((f, loan(f)?))
    })?;
    let mut uses = Uses {
        owner: loan.owner,
        name: forward::name(loan.owner),
        method: None,
        opaque: false,
    };
    uses.visit_block(&f.block);
    let method = uses.method?;
    if uses.opaque || !witness(file, &loan, &method) {
        return None;
    }
    let Loan {
        object,
        source,
        associated,
        value,
        ..
    } = loan;
    let edits = vec![(
        object.span().byte_range(),
        "dyn __rr_dyn_lending::Bridge".into(),
    )];
    // Keep the method name and call sites unchanged. The new trait remains
    // in its own module so it cannot affect method lookup on other types.
    let extra = format!("
mod __rr_dyn_lending {{
    pub(super) trait Bridge {{
        fn {method}<'a>(&'a mut self) -> ::core::option::Option<super::{value}<'a>>;
    }}
    impl<T: 'static + for<'a> super::{source}<{associated}<'a> = super::{value}<'a>>> Bridge for T {{
        fn {method}<'a>(&'a mut self) -> ::core::option::Option<super::{value}<'a>> {{
            <Self as super::{source}>::{method}(self)
        }}
    }}
}}
");
    Some((edits, extra))
}
