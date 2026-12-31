//! A test selection needs a known source context and a linked harness.
//! Plain source-only lowering never opts into this profile.
use super::{Program, error_at, name};
use crate::{Diagnostic, Result};
use syn::{AttrStyle, Item, ItemFn, Meta, ReturnType, Type, spanned::Spanned};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TestMode {
    Reject,
    RequireGraph,
    Harness,
    /// Harness support plus bindings resolved by module selection.
    Resolved,
}

pub(crate) fn is_test(f: &ItemFn) -> bool {
    f.attrs.iter().any(|a| a.path().is_ident("test"))
}

impl Program<'_> {
    pub(super) fn test_context_error(&self, f: &ItemFn) -> Diagnostic {
        error_at(
            "test-context",
            "a selected test requires a resolved source context and a linked harness",
            self.source,
            f.sig.ident.span(),
        )
    }

    pub(super) fn select_test(&mut self, index: usize, mode: TestMode, total: bool) -> Result<()> {
        let Item::Fn(f) = &self.file.items[index] else {
            unreachable!()
        };
        if !is_test(f) || mode == TestMode::Reject {
            return Ok(());
        }
        if mode == TestMode::RequireGraph {
            return Err(self.test_context_error(f));
        }
        // Never allow an imported attribute to stand in for the built-in
        // test macro, or a test called main to become a binary entry point.
        if name(&f.sig.ident) == "main"
            || f.attrs
                .iter()
                .filter_map(|attr| attr.path().get_ident())
                .any(|id| {
                    let id = name(id);
                    matches!(id.as_str(), "test" | "ignore" | "should_panic")
                        && (self.macros.contains(&id)
                            || self.bindings.get(&id).is_some_and(|indices| {
                                indices.iter().any(|&i| {
                                    matches!(
                                        self.file.items[i],
                                        Item::Use(_) | Item::ExternCrate(_)
                                    )
                                })
                            }))
                })
        {
            return Err(error_at(
                "test-function",
                "ambiguous test binding or entry point",
                self.source,
                f.sig.ident.span(),
            ));
        }
        let unit = match &f.sig.output {
            ReturnType::Default => true,
            ReturnType::Type(_, ty) => matches!(&**ty, Type::Tuple(t) if t.elems.is_empty()),
        };
        if !unit || f.sig.generics != syn::Generics::default() {
            return Err(error_at(
                "test-function",
                "a selected test must be non-generic and return unit",
                self.source,
                f.sig.span(),
            ));
        }
        let mut ignored = false;
        let mut panics = false;
        for attr in &f.attrs {
            let option = if attr.path().is_ident("ignore") {
                &mut ignored
            } else if attr.path().is_ident("should_panic") && !total {
                &mut panics
            } else if attr.path().is_ident("should_panic") {
                return Err(error_at(
                    "test-totality",
                    "a panic-expected test cannot request totality",
                    self.source,
                    attr.span(),
                ));
            } else {
                continue;
            };
            if *option
                || !matches!(attr.style, AttrStyle::Outer)
                || !matches!(attr.meta, Meta::Path(_))
            {
                return Err(error_at(
                    "test-function",
                    "expected a single bare test option",
                    self.source,
                    attr.span(),
                ));
            }
            *option = true;
        }
        self.test_root = Some(f.sig.fn_token.span.byte_range().start);
        self.test_context = Some(true);
        Ok(())
    }
}
