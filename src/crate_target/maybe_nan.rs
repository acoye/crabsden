//! Replace only paths to the standard MaybeNan type. Each translated
//! crate owns one public wrapper; no local name is added to user scopes.
use crate::{Diagnostic, Result, forward};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use syn::{
    Item, UseTree,
    visit::{self, Visit},
};

const SUPPORT: &str = r#"
/// Public so that callers can construct and pass the library's own type.
pub mod __rr_maybe_nan {
    mod sealed {
        pub trait Format {}
        impl Format for f32 {}
        impl Format for f64 {}
    }

    /// A possibly NaN floating-point value. Only non-NaNs have observable
    /// bits in the source language. Use a single quiet NaN for all others.
    #[repr(transparent)]
    #[derive(Clone, Copy, Default, PartialEq, PartialOrd)]
    pub struct MaybeNan<F: sealed::Format>(F);

    impl<F: sealed::Format> MaybeNan<F> {
        pub const fn new(value: F) -> Self { Self(value) }
    }

    impl<F: sealed::Format> From<F> for MaybeNan<F> {
        fn from(value: F) -> Self { Self(value) }
    }

    impl From<MaybeNan<f32>> for MaybeNan<f64> {
        fn from(value: MaybeNan<f32>) -> Self { Self(f64::from(value.0)) }
    }

    impl<F> ::core::ops::Neg for MaybeNan<F>
    where F: sealed::Format + ::core::ops::Neg<Output = F> {
        type Output = Self;
        fn neg(self) -> Self { Self(-self.0) }
    }
"#;

const SCALAR: &str = r#"
    impl MaybeNan<FLOAT> {
        pub const fn is_nan(self) -> bool { self.0.is_nan() }
        pub const fn abs(self) -> Self { Self(self.0.abs()) }
        pub const fn copysign(self, sign: FLOAT) -> Self { Self(self.0.copysign(sign)) }
        // The second operand wins even a tie between differently signed
        // zeros. A single NaN loses to the numeric operand in either order.
        pub const fn min(self, rhs: Self) -> Self {
            if self.0 < rhs.0 || rhs.is_nan() { self } else { rhs }
        }
        pub const fn max(self, rhs: Self) -> Self {
            if self.0 > rhs.0 || rhs.is_nan() { self } else { rhs }
        }
        pub fn floor(self) -> Self { Self(self.0.floor()) }
        pub fn ceil(self) -> Self { Self(self.0.ceil()) }
        pub fn round(self) -> Self { Self(self.0.round()) }
        pub fn trunc(self) -> Self { Self(self.0.trunc()) }
        pub fn sqrt(self) -> Self { Self(self.0.sqrt()) }
        pub fn mul_add(self, factor: Self, term: Self) -> Self {
            Self(self.0.mul_add(factor.0, term.0))
        }
        pub fn to_bits(self) -> BITS {
            if self.is_nan() { FLOAT::NAN.to_bits() } else { self.0.to_bits() }
        }
    }
"#;

pub(super) fn install(root: &mut String, sources: &BTreeMap<PathBuf, String>) -> Result<()> {
    if sources.values().any(|text| text.contains("__rr_maybe_nan")) {
        return Err(Diagnostic::new(
            "maybe-nan",
            "reserved MaybeNan support module name",
        ));
    }
    root.push_str(SUPPORT);
    for (float, bits) in [("f32", "u32"), ("f64", "u64")] {
        root.push_str(&SCALAR.replace("FLOAT", float).replace("BITS", bits));
    }
    for (op, method, symbol) in [
        ("Add", "add", "+"),
        ("Sub", "sub", "-"),
        ("Mul", "mul", "*"),
        ("Div", "div", "/"),
        ("Rem", "rem", "%"),
    ] {
        root.push_str(&format!(
            r#"
    impl<F> ::core::ops::{op} for MaybeNan<F>
    where F: sealed::Format + ::core::ops::{op}<Output = F> {{
        type Output = Self;
        fn {method}(self, rhs: Self) -> Self {{ Self(self.0 {symbol} rhs.0) }}
    }}
    impl<F> ::core::ops::{op}Assign for MaybeNan<F>
    where F: sealed::Format + ::core::ops::{op}Assign {{
        fn {method}_assign(&mut self, rhs: Self) {{ self.0 {symbol}= rhs.0; }}
    }}
"#
        ));
    }
    root.push_str("}\n");
    Ok(())
}

fn standard(id: &syn::Ident) -> bool {
    matches!(forward::name(id).as_str(), "core" | "std")
}

fn only_wrapper(tree: &UseTree) -> bool {
    match tree {
        UseTree::Name(n) => n.ident == "MaybeNan",
        UseTree::Rename(n) => n.ident == "MaybeNan",
        UseTree::Group(g) => !g.items.is_empty() && g.items.iter().all(only_wrapper),
        _ => false,
    }
}

#[derive(Default)]
struct Scan {
    opaque: bool,
    prefixes: Vec<Range<usize>>,
}

impl Visit<'_> for Scan {
    fn visit_item(&mut self, item: &Item) {
        self.opaque |= forward::defined_names(item)
            .iter()
            .any(|id| id == "core" || id == "std");
        visit::visit_item(self, item);
    }

    fn visit_item_macro(&mut self, _: &syn::ItemMacro) {
        self.opaque = true;
    }
    fn visit_stmt_macro(&mut self, _: &syn::StmtMacro) {
        self.opaque = true;
    }
    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.opaque = true;
    }
    fn visit_type_param(&mut self, p: &syn::TypeParam) {
        self.opaque |= standard(&p.ident);
        visit::visit_type_param(self, p);
    }
    fn visit_attribute(&mut self, attr: &syn::Attribute) {
        self.opaque |=
            attr.path().is_ident("no_implicit_prelude") || attr.path().is_ident("cfg_attr");
    }

    fn visit_item_use(&mut self, u: &syn::ItemUse) {
        if u.attrs.is_empty()
            && let UseTree::Path(first) = &u.tree
            && standard(&first.ident)
            && let UseTree::Path(num) = &*first.tree
            && num.ident == "num"
            && only_wrapper(&num.tree)
        {
            let start = u.leading_colon.map_or(first.ident.span(), |c| c.spans[0]);
            self.prefixes
                .push(start.byte_range().start..num.ident.span().byte_range().end);
        }
        visit::visit_item_use(self, u);
    }

    fn visit_path(&mut self, path: &syn::Path) {
        if path.segments.len() >= 3
            && standard(&path.segments[0].ident)
            && path.segments[0].arguments.is_none()
            && path.segments[1].ident == "num"
            && path.segments[1].arguments.is_none()
            && path.segments[2].ident == "MaybeNan"
        {
            let start = path
                .leading_colon
                .map_or(path.segments[0].ident.span(), |c| c.spans[0]);
            self.prefixes
                .push(start.byte_range().start..path.segments[1].ident.span().byte_range().end);
        }
        visit::visit_path(self, path);
    }
}

pub(super) fn adapt(rust: &mut String) -> Result<usize> {
    if !rust.contains("MaybeNan") {
        return Ok(0);
    }
    let mut scan = Scan::default();
    scan.visit_file(&forward::parse(rust)?);
    if scan.opaque || scan.prefixes.is_empty() {
        return Ok(0);
    }
    scan.prefixes.sort_unstable_by_key(|p| p.start);
    let mut output = String::new();
    let mut cursor = 0;
    for edit in &scan.prefixes {
        output.push_str(
            rust.get(cursor..edit.start)
                .ok_or_else(|| Diagnostic::new("maybe-nan", "overlapping MaybeNan paths"))?,
        );
        output.push_str("crate::__rr_maybe_nan");
        cursor = edit.end;
    }
    output.push_str(&rust[cursor..]);
    *rust = output;
    Ok(scan.prefixes.len())
}
