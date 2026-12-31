//! A borrowed gzip decoder implements Read. A same-named inherent method
//! on a retained local type cannot be reached through this receiver.
use super::*;
use syn::{ExprMethodCall, Local, parse_quote};

fn independent_argument(arg: &Expr) -> bool {
    match arg {
        Expr::Lit(l) => l.attrs.is_empty() && matches!(l.lit, syn::Lit::Int(_)),
        Expr::Path(p) => {
            p.attrs.is_empty()
                && p.qself.is_none()
                && p.path.get_ident().is_some_and(|id| id != "self")
        }
        _ => false,
    }
}

impl Rewriter<'_, '_> {
    // The inverse collision also matters. Flattening may put Read in
    // scope in an unrelated impl. Rust checks an exact inherent receiver
    // first. Never infer through autoref, Deref, or another impl. Restrict
    // arguments to independent values so UFCS needs no two-phase borrow.
    // The resulting Self path still goes through member/extension checks.
    pub(super) fn inherent_adapter(&self, call: &ExprMethodCall) -> bool {
        let Item::Impl(i) = self.original else {
            return false;
        };
        self.outer_impl
            && i.trait_.is_none()
            && i.generics.where_clause.is_none()
            && i.generics
                .params
                .iter()
                .all(|p| matches!(p, GenericParam::Lifetime(_)))
            && self.receiver == Some(Receiver::Mutable)
            && call.attrs.is_empty()
            && *call.receiver == parse_quote!(self)
            && matches!(
                (name(&call.method).as_str(), call.args.len()),
                ("bytes", 0) | ("take", 1)
            )
            && call.args.iter().all(independent_argument)
            && i.items.iter().any(|member| {
                let syn::ImplItem::Fn(f) = member else {
                    return false;
                };
                f.sig.ident == call.method
                    && Receiver::of(member) == self.receiver
                    && f.sig.receiver().is_some_and(|r| {
                        r.attrs.is_empty() && matches!(r.reference, Some((_, None)))
                    })
                    && f.sig.inputs.len() == call.args.len() + 1
                    && f.sig.asyncness.is_none()
                    && f.attrs.iter().all(|a| a.path().is_ident("doc"))
            })
    }

    // Called after path resolution, so aliases are canonical here. Do not
    // infer through a type annotation, pattern, coercion or arbitrary call.
    pub(super) fn record_stream(&mut self, local: &Local) {
        if self.closure.compression
            && local.attrs.is_empty()
            && let Pat::Ident(id) = &local.pat
            && id.attrs.is_empty()
            && id.by_ref.is_none()
            && id.subpat.is_none()
            && let Some(init) = &local.init
            && init.diverge.is_none()
            && let Expr::Call(call) = &*init.expr
            && call.attrs.is_empty()
        {
            if call.args.len() == 1
                && id.mutability.is_some()
                && *call.func == parse_quote!(::flate2::bufread::GzDecoder::new)
            {
                self.scope().decoders.insert(name(&id.ident));
            } else if call.args.len() == 2
                && (*call.func == parse_quote!(::flate2::write::GzEncoder::new)
                    || *call.func == parse_quote!(::flate2::write::ZlibEncoder::new))
            {
                self.scope().encoders.insert(name(&id.ident));
            }
        }
    }

    pub(super) fn encoder_finish(&self, call: &ExprMethodCall) -> bool {
        if call.method == "finish"
            && call.attrs.is_empty()
            && call.turbofish.is_none()
            && call.args.is_empty()
            && let Expr::Path(p) = &*call.receiver
            && p.qself.is_none()
            && p.attrs.is_empty()
            && let Some(id) = p.path.get_ident()
        {
            let key = name(id);
            return self
                .scopes
                .iter()
                .rev()
                .find(|s| s.values.contains(&key) || s.items.has_value(&key))
                .is_some_and(|s| s.encoders.contains(&key));
        }
        false
    }

    pub(super) fn decoder_take(&self, call: &ExprMethodCall) -> bool {
        if call.method == "take"
            && call.attrs.is_empty()
            && call.turbofish.is_none()
            && call.args.len() == 1
            && let Expr::Paren(p) = &*call.receiver
            && p.attrs.is_empty()
            && let Expr::Reference(r) = &*p.expr
            && r.mutability.is_some()
            && r.attrs.is_empty()
            && let Expr::Path(path) = &*r.expr
            && path.attrs.is_empty()
            && path.qself.is_none()
            && let Some(id) = path.path.get_ident()
        {
            let key = name(id);
            return self
                .scopes
                .iter()
                .rev()
                .find(|s| s.values.contains(&key) || s.items.has_value(&key))
                .is_some_and(|s| s.decoders.contains(&key));
        }
        false
    }

    // Qualification would change meaning if the original scope could
    // supply another trait. Require the actual Read import and reject
    // unverified extension traits, including anonymous imports.
    pub(super) fn check_read(&mut self) -> Result<()> {
        self.index.check_extension(self.module, "take")?;
        if self.scopes.iter().any(|s| s.block_traits) {
            return Err(compression::invalid());
        }
        let mut read = false;
        for item in &self.index.graph.module(self.module)?.items {
            if matches!(item, Item::Trait(_) | Item::TraitAlias(_)) {
                return Err(compression::invalid());
            }
            let Item::Use(u) = item else { continue };
            if forward::has_glob(&u.tree) {
                return Err(compression::invalid());
            }
            for key in forward::defined_names(item) {
                let import = self
                    .index
                    .derive_import(self.module, &key)
                    .ok_or_else(compression::invalid)?;
                let mut trace = BTreeSet::new();
                match self
                    .index
                    .find(self.module, &import.path, import.absolute, &mut trace)
                {
                    Ok(resolved) => match resolved.target {
                        Target::Standard
                            if matches!(&resolved.path[..], [a,b,c] if a == "std" && b == "io" && c == "Read")
                                && !self.local(&key, false) =>
                        {
                            self.closure.modules.extend(trace);
                            read = true;
                        }
                        Target::Item(id)
                            if matches!(
                                self.index.item(&id),
                                Item::Trait(_) | Item::TraitAlias(_)
                            ) =>
                        {
                            return Err(compression::invalid());
                        }
                        _ => {}
                    },
                    Err(_)
                        if self.index.known_import(self.module, import)
                            || compression::prefix(
                                &import.path.iter().map(name).collect::<Vec<_>>(),
                            ) => {}
                    Err(_) => return Err(compression::invalid()),
                }
            }
        }
        if read {
            Ok(())
        } else {
            Err(compression::invalid())
        }
    }
}
