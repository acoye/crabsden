//! A single private glob may supply the supported lane operations. Replace
//! it with an explicit list, never a glob over the generated helper module.
use crate::forward::name;
use std::collections::BTreeSet;
use syn::{
    Item, UseTree, Visibility,
    visit::{self, Visit},
};

#[derive(Default)]
struct Check {
    reject: bool,
    quads: bool,
    signed: bool,
    unsigned: bool,
    types: BTreeSet<&'static str>,
    traits: BTreeSet<&'static str>,
}

fn reserved(key: &str) -> bool {
    key.starts_with("Simd")
        || matches!(key, "Mask" | "Select" | "simd_swizzle")
        || key.split_once('x').is_some_and(|(lane, n)| {
            matches!(
                lane,
                "u8" | "i8"
                    | "mask8"
                    | "mask16"
                    | "mask32"
                    | "mask64"
                    | "u16"
                    | "i16"
                    | "u32"
                    | "i32"
                    | "u64"
                    | "i64"
                    | "f32"
                    | "f64"
                    | "isize"
                    | "usize"
            ) && !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit())
        })
}

impl Visit<'_> for Check {
    fn visit_item(&mut self, item: &Item) {
        self.reject |= crate::forward::defined_names(item).iter().any(|key| {
            matches!(
                key.as_str(),
                "core" | "std" | "u64" | "u16" | "i16" | "u32" | "f32" | "Clone" | "Copy"
            )
        });
        visit::visit_item(self, item);
    }

    fn visit_type_param(&mut self, param: &syn::TypeParam) {
        self.reject |= matches!(
            name(&param.ident).as_str(),
            "u64" | "u16" | "i16" | "u32" | "f32"
        );
        visit::visit_type_param(self, param);
    }

    fn visit_path(&mut self, p: &syn::Path) {
        if p.leading_colon.is_none()
            && let Some(head) = p.segments.first()
            && head.arguments.is_none()
        {
            let key = name(&head.ident);
            match key.as_str() {
                "u64x4" => self.quads = true,
                "i16x32" => self.signed = true,
                "u16x32" => self.unsigned = true,
                _ => {
                    if let Some(alias) = ["f32x8", "mask32x8", "u32x8", "Simd"]
                        .into_iter()
                        .find(|alias| *alias == key)
                    {
                        self.types.insert(alias);
                    } else {
                        return visit::visit_path(self, p);
                    }
                }
            };
            for tail in p.segments.iter().skip(1) {
                self.visit_path_segment(tail);
            }
            return;
        }
        visit::visit_path(self, p);
    }

    fn visit_expr_method_call(&mut self, call: &syn::ExprMethodCall) {
        let needed = match name(&call.method).as_str() {
            "simd_lt" => Some("SimdPartialOrd"),
            "simd_eq" | "simd_ne" => Some("SimdPartialEq"),
            "select" => Some("Select"),
            "reduce_min" => Some("SimdUint"),
            _ => None,
        };
        if let Some(t) = needed {
            self.traits.insert(t);
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_ident(&mut self, id: &syn::Ident) {
        // Any other occurrence could be a binding, a qualified reference
        // to a different type, or a name outside the supported prelude.
        let key = name(id);
        self.reject |= reserved(&key) || matches!(key.as_str(), "core" | "std");
    }

    fn visit_item_use(&mut self, u: &syn::ItemUse) {
        if !matches!(u.vis, Visibility::Inherited) || !u.attrs.is_empty() {
            self.reject = true;
        } else if let UseTree::Path(p) = &u.tree
            && p.ident == "core"
        {
            self.visit_use_tree(&p.tree);
        } else {
            visit::visit_item_use(self, u);
        }
    }

    fn visit_item_mod(&mut self, _: &syn::ItemMod) {
        self.reject = true;
    }
    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.reject = true;
    }
    fn visit_token_stream(&mut self, _: &proc_macro2::TokenStream) {
        self.reject = true;
    }
    fn visit_attribute(&mut self, a: &syn::Attribute) {
        let safe = match &a.meta {
            syn::Meta::NameValue(n) if a.path().is_ident("doc") => {
                matches!(&n.value, syn::Expr::Lit(_))
            }
            syn::Meta::Path(p) => p.is_ident("inline"),
            syn::Meta::List(l) if a.path().is_ident("inline") => l
                .parse_args::<syn::Ident>()
                .is_ok_and(|id| id == "always" || id == "never"),
            syn::Meta::List(l) if a.path().is_ident("derive") => l
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Ident, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|ids| ids.iter().all(|id| id == "Clone" || id == "Copy")),
            _ => false,
        };
        self.reject |= !safe;
    }
}

pub(super) struct Prelude {
    pub(super) replacement: String,
    pub(super) shared: bool,
    pub(super) quads: bool,
    pub(super) signed: bool,
}

pub(super) fn select(file: &syn::File) -> Option<Prelude> {
    let mut check = Check::default();
    let mut seen = false;
    for attr in &file.attrs {
        check.visit_attribute(attr);
    }
    let relative: syn::ItemUse = syn::parse_quote!(
        use core::simd::prelude::*;
    );
    let absolute: syn::ItemUse = syn::parse_quote!(
        use ::core::simd::prelude::*;
    );
    for item in &file.items {
        if let Item::Use(u) = item
            && (*u == relative || *u == absolute)
        {
            if seen {
                return None;
            }
            seen = true;
        } else {
            check.visit_item(item);
        }
    }
    if !seen || check.reject {
        return None;
    }
    if !check.types.is_empty() {
        if check.signed || check.unsigned || check.quads {
            return None;
        }
        let names = check
            .types
            .into_iter()
            .chain(check.traits)
            .collect::<Vec<_>>()
            .join(",");
        return Some(Prelude {
            replacement: format!("crate::__rr_lanes::{{{names}}}"),
            shared: true,
            quads: false,
            signed: false,
        });
    }
    let replacement = match (check.quads, check.unsigned, check.signed) {
        (true, false, false) => "self::__rr_byte_lanes::u64x4",
        (false, true, true) => "self::__rr_byte_lanes::{u16x32,i16x32,SimdPartialOrd}",
        (true, true, true) => "self::__rr_byte_lanes::{u64x4,u16x32,i16x32,SimdPartialOrd}",
        _ => return None,
    };
    Some(Prelude {
        replacement: replacement.into(),
        shared: false,
        quads: check.quads,
        signed: check.signed,
    })
}

#[test]
fn shared_prelude_never_guesses_between_bindings() {
    for extra in [
        "use parent::Samples as f32x8;",
        "use sibling::mask32x8;",
        "pub use parent::Simd;",
        "use other::Select;",
        "type f32 = u32;",
        "struct mask32x8;",
        "fn f<Simd>() {}",
        "fn f() { let r#f32x8 = 0; }",
        "fn f() { make_inputs!(); }",
        "use parent::Clone;",
        "#[derive(Custom)] struct Hidden;",
    ] {
        let original = format!(
            "use core::simd::prelude::*; use core::simd::StdFloat;
            fn root(x:f32x8) -> f32x8 {{ x.sqrt() }} {extra}"
        );
        let mut rust = original.clone();
        let mut shared = false;
        assert_eq!(super::adapt(&mut rust, &mut shared).unwrap(), 0, "{extra}");
        assert_eq!(rust, original);
        assert!(!shared);
    }
}

#[test]
fn prelude_is_transactional_with_conflicting_or_opaque_scopes() {
    for extra in [
        "use super::*;",
        "use super::u64x4;",
        "use crate::peer::Container as u64x4;",
        "pub use self::u64x4 as Public;",
        "use core::simd::prelude::*;",
        "mod nested;",
        "fn f() { let u64x4 = 1; }",
        "fn f() { use mine::u64x4; }",
        "fn f<u64x4>(_: u64x4) {}",
        "fn f() { hidden!(); }",
        "fn f() { let _ = sibling::u64x4::splat(1); }",
        "type i16 = i32;",
        "struct r#u64x4;",
    ] {
        let original = format!(
            "use core::simd::prelude::*; use core::slice::chunk_at_mut;
            fn open() -> u64x4 {{ u64x4::splat(0) }} {extra}"
        );
        let mut rust = original.clone();
        assert_eq!(super::adapt(&mut rust, &mut false).unwrap(), 0, "{extra}");
        assert_eq!(rust, original);
    }
}

pub(super) const QUADS: &str = r#"
    #[derive(Clone, Copy)]
    #[repr(C, align(32))]
    pub struct Quads { lanes: [u64; 4] }
    pub use self::Quads as u64x4;

    impl Quads {
        pub fn from_slice(slice: &[u64]) -> Self {
            let Some(lanes) = slice.first_chunk::<4>() else { ::std::process::abort() };
            Self { lanes: *lanes }
        }
        pub fn splat(value: u64) -> Self { Self { lanes: [value; 4] } }
        pub fn to_array(self) -> [u64; 4] { self.lanes }
    }
    impl ::core::ops::Add for Quads {
        type Output = Self;
        fn add(self, rhs: Self) -> Self {
            Self { lanes: ::core::array::from_fn(|i| self.lanes[i].wrapping_add(rhs.lanes[i])) }
        }
    }
    impl ::core::ops::BitAnd for Quads {
        type Output = Self;
        fn bitand(self, rhs: Self) -> Self {
            Self { lanes: ::core::array::from_fn(|i| self.lanes[i] & rhs.lanes[i]) }
        }
    }
    impl ::core::ops::BitXor for Quads {
        type Output = Self;
        fn bitxor(self, rhs: Self) -> Self {
            Self { lanes: ::core::array::from_fn(|i| self.lanes[i] ^ rhs.lanes[i]) }
        }
    }
"#;

pub(super) const SIGNED: &str = r#"
    #[derive(Clone, Copy)]
    #[repr(C, align(64))]
    pub struct Shorts<T> { lanes: [T; 32] }
    pub type Unsigned = Shorts<u16>;
    pub type Signed = Shorts<i16>;
    pub use self::{Unsigned as u16x32, Signed as i16x32};
    impl<T: Copy> Shorts<T> {
        pub fn from_slice(slice: &[T]) -> Self {
            let Some(lanes) = slice.first_chunk::<32>() else { ::std::process::abort() };
            Self { lanes: *lanes }
        }
        pub fn splat(value: T) -> Self { Self { lanes: [value; 32] } }
        pub fn to_array(self) -> [T; 32] { self.lanes }
    }
    pub trait Reinterpret: Copy { fn from_bits(n: u16) -> Self; }
    impl Reinterpret for i16 { fn from_bits(n: u16) -> Self { n as i16 } }
    impl Unsigned {
        pub fn cast<T: Reinterpret>(self) -> Shorts<T> {
            Shorts { lanes: self.lanes.map(T::from_bits) }
        }
    }
    pub trait SimdPartialOrd {
        fn simd_lt(self, other: Self) -> Comparison;
    }
    impl SimdPartialOrd for Signed {
        fn simd_lt(self, other: Self) -> Comparison {
            Comparison { lanes: ::core::array::from_fn(|i| -((self.lanes[i] < other.lanes[i]) as i16)) }
        }
    }
    #[derive(Clone, Copy)]
    #[repr(C, align(64))]
    pub struct Comparison { lanes: [i16; 32] }
    impl Comparison {
        pub fn to_bitmask(self) -> u64 {
            let mut out = 0u64;
            for (i, n) in self.lanes.iter().enumerate() { out |= ((*n < 0) as u64) << i; }
            out
        }
    }
"#;
