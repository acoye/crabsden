//! Require lexical evidence for these inherent methods instead of treating
//! any receiver as a candidate. Trait imports have separate resolution.
use super::{Item, Receiver, Validator, name};
use proc_macro2::Span;
use syn::{ExprMethodCall, ExprPath, Path, Type, TypePath};

impl Receiver {
    pub(super) fn unsigned(id: &str) -> bool {
        matches!(id, "u8" | "u16" | "u32" | "u64" | "u128" | "usize")
    }

    pub(super) fn prelude(id: &str) -> Option<Self> {
        match id {
            "Option" => Some(Self::Option),
            "str" => Some(Self::Text),
            "f32" | "f64" => Some(Self::Float),
            "i8" | "i16" | "i32" | "i64" | "i128" | "isize" => Some(Self::Signed),
            n if Self::unsigned(n) => Some(Self::Unsigned),
            _ => None,
        }
    }

    fn intrinsic(self) -> Option<&'static str> {
        match self {
            Self::Option => Some("get_or_insert"),
            Self::Unsigned => Some("is_multiple_of"),
            Self::Slice | Self::UnsignedSlice | Self::Text => Some("split_at_checked"),
            Self::Formatter => Some("write_str"),
            _ => None,
        }
    }
}

fn selected(method: &str) -> bool {
    matches!(
        method,
        "get_or_insert" | "is_multiple_of" | "split_at_checked" | "write_str"
    )
}

impl Validator<'_, '_> {
    // Keep the Option receiver itself intact. Only a direct Some binding
    // from an unshadowed Option<&Record> parameter carries its field types.
    pub(super) fn remember_optional_record(&mut self, arg: &syn::PatType) {
        if let syn::Pat::Ident(id) = &*arg.pat
            && id.subpat.is_none()
            && id.by_ref.is_none()
            && let Type::Path(p) = &*arg.ty
            && p.qself.is_none()
            && p.path.leading_colon.is_none()
            && p.path.segments.len() == 1
            && p.path.segments[0].ident == "Option"
            && !self.program.bindings.contains_key("Option")
            && !self.inherited("Option")
            && !self.scopes.iter().any(|s| {
                s.types.contains("Option")
                    || s.items.types.contains("Option")
                    || s.imports.contains("Option")
            })
            && let syn::PathArguments::AngleBracketed(args) = &p.path.segments[0].arguments
            && args.args.len() == 1
            && let syn::GenericArgument::Type(Type::Reference(reference)) = &args.args[0]
            && let Some(Receiver::Record(index)) = self.typed_receiver(&reference.elem)
        {
            self.scope().optional_records.insert(name(&id.ident), index);
        }
    }

    pub(super) fn optional_record_binding(&self, local: &syn::Local) -> Option<(String, usize)> {
        let init = local.init.as_ref()?;
        if init.diverge.is_some()
            && let syn::Expr::Path(p) = &*init.expr
            && p.qself.is_none()
            && let Some(id) = p.path.get_ident()
            && let syn::Pat::TupleStruct(pat) = &local.pat
            && pat.qself.is_none()
            && self.option_variant(&pat.path, "Some")
            && pat.elems.len() == 1
            && let syn::Pat::Ident(binding) = &pat.elems[0]
            && binding.subpat.is_none()
            && !self.pattern_constant(&name(&binding.ident))
        {
            let key = name(id);
            let scope = self.scopes.iter().rev().find(|s| {
                s.values.contains(&key) || s.items.has_value(&key) || s.imports.contains(&key)
            })?;
            return Some((name(&binding.ident), *scope.optional_records.get(&key)?));
        }
        None
    }

    pub(super) fn option_variant(&self, path: &Path, variant: &str) -> bool {
        path.is_ident(variant)
            && !self.program.bindings.contains_key(variant)
            && !self.inherited(variant)
            && !self.scopes.iter().any(|s| {
                s.values.contains(variant)
                    || s.items.has_value(variant)
                    || s.imports.contains(variant)
            })
    }

    pub(super) fn trait_conflict(&self, method: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope.items.trait_methods.contains(method))
            || self.program.file.items.iter().any(|item| {
                matches!(item, Item::Trait(_)) && super::super::has_method(item, method)
            })
    }

    pub(super) fn inherent_method(&mut self, call: &ExprMethodCall, method: &str) -> bool {
        if matches!(method, "to_radians" | "sin_cos")
            && self.receiver(&call.receiver) == Some(Receiver::Float)
        {
            if !call.args.is_empty() || call.turbofish.is_some() {
                self.reject(
                    "unresolved-method",
                    "expected a floating-point method without arguments",
                    call.method.span(),
                );
            }
            if self.trait_conflict(method) {
                self.reject(
                    "ambiguous-method",
                    "a local trait can change floating-point dispatch",
                    call.method.span(),
                );
            }
            self.checked.obligations.insert(
                "Check floating-point accuracy and exceptional inputs on the target. Trigonometric results can differ in their final bits.".into(),
            );
            return true;
        }
        if !selected(method) {
            return false;
        }
        let receiver = self
            .receiver(&call.receiver)
            .or_else(|| self.string_source(&call.receiver).then_some(Receiver::Text));
        let Some(receiver) = receiver else {
            return false;
        };
        let span = call.method.span();
        if self.trait_conflict(method) {
            if receiver.intrinsic() == Some(method) {
                self.reject(
                    "ambiguous-method",
                    "a local trait can change method selection",
                    span,
                );
            }
            return false;
        }
        self.review_intrinsic(
            receiver,
            method,
            call.args.len() == 1 && call.turbofish.is_none(),
            span,
        )
    }

    pub(super) fn inherent_call(&mut self, expr: &ExprPath, arity: usize) {
        let Some(last) = expr.path.segments.last() else {
            return;
        };
        let method = name(&last.ident);
        if !selected(&method) {
            return;
        }
        let receiver = match &expr.qself {
            Some(q) if q.position == 0 && expr.path.segments.len() == 1 => {
                self.typed_receiver(&q.ty)
            }
            None if expr.path.segments.len() > 1 => {
                let mut path = expr.path.clone();
                path.segments.pop();
                path.segments.pop_punct();
                self.typed_receiver(&Type::Path(TypePath { qself: None, path }))
            }
            _ => None,
        };
        if let Some(receiver) = receiver {
            self.review_intrinsic(
                receiver,
                &method,
                arity == 2 && last.arguments.is_none(),
                last.ident.span(),
            );
        }
    }

    fn review_intrinsic(
        &mut self,
        receiver: Receiver,
        method: &str,
        valid_args: bool,
        span: Span,
    ) -> bool {
        if receiver.intrinsic().is_none() && receiver != Receiver::Signed {
            return false;
        }
        if receiver.intrinsic() != Some(method) || !valid_args {
            self.reject(
                "unresolved-method",
                "unsupported receiver or arguments for this inherent method",
                span,
            );
            return true;
        }
        match receiver {
            Receiver::Option => self.obligation(
                "destruction",
                span,
                "justify dropping the unused argument when the option is already populated",
            ),
            Receiver::Formatter => {
                self.checked.needs_std = true;
                self.obligation(
                    "formatting",
                    span,
                    "justify formatter output, including error handling",
                );
            }
            _ => {}
        }
        true
    }
}
