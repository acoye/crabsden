//! Redirect only recognized private imports. The original expressions stay
//! in place, so Rust still resolves aliases, local shadows and evaluation order.
use crate::{Diagnostic, Result, forward};
use std::ops::Range;
use syn::{Item, ItemUse, UseTree, Visibility, spanned::Spanned};

mod prelude;
mod shared;
mod words;

const MODULE: &str = "__rr_byte_lanes";
const SHARED: &str = "__rr_lanes";

pub(super) fn install(root: &mut String) -> Result<()> {
    let file = forward::parse(root)?;
    if file
        .items
        .iter()
        .flat_map(forward::defined_names)
        .any(|s| s == SHARED)
    {
        return Err(Diagnostic::new(
            "byte-lanes",
            "reserved shared lane module name",
        ));
    }
    root.push_str(shared::SUPPORT);
    root.push_str(COMPARE);
    words::operators(root, "u32x8", "u32");
    root.push_str("}\n");
    Ok(())
}

const CHUNK: &str = r#"
    pub fn chunk_at_mut<T, const N: usize>(slice: &mut [T], start: usize) -> &mut [T; N] {
        // Check the two bounds separately, without computing start + N.
        slice.split_at_mut(start).1.first_chunk_mut::<N>()
            .expect("chunk exceeds the remaining slice")
    }
"#;

const COMPARE: &str = r#"
    pub trait SimdPartialEq: Sized {
        type Mask;
        fn simd_eq(self, other: Self) -> Self::Mask;
        fn simd_ne(self, other: Self) -> Self::Mask;
    }
"#;

// WIDTH is always a known numeric literal. A mask's signed byte is -1 for
// true, and the first lane becomes the low bit of a full u64 (even for 32).
const VECTOR: &str = r#"
    #[derive(Clone, Copy)]
    #[repr(C, align(WIDTH))]
    pub struct BytesWIDTH { bytes: [u8; WIDTH] }
    #[allow(unused_imports)]
    pub use self::BytesWIDTH as u8xWIDTH;

    impl BytesWIDTH {
        pub fn from_slice(slice: &[u8]) -> Self {
            let Some(bytes) = slice.first_chunk::<WIDTH>() else {
                ::std::process::abort()
            };
            Self { bytes: *bytes }
        }

        pub fn from_array(bytes: [u8; WIDTH]) -> Self { Self { bytes } }
        pub fn to_array(self) -> [u8; WIDTH] { self.bytes }
        pub fn splat(value: u8) -> Self { Self { bytes: [value; WIDTH] } }

        pub fn copy_to_slice(self, slice: &mut [u8]) {
            let Some(bytes) = slice.first_chunk_mut::<WIDTH>() else {
                ::std::process::abort()
            };
            *bytes = self.bytes;
        }
    }

    #[derive(Clone, Copy)]
    #[repr(C, align(WIDTH))]
    pub struct MaskWIDTH { lanes: [i8; WIDTH] }

    impl MaskWIDTH {
        pub fn to_bitmask(self) -> u64 {
            let mut bits = 0u64;
            for (index, lane) in self.lanes.iter().enumerate() {
                bits |= ((*lane < 0) as u64) << index;
            }
            bits
        }
    }

    impl SimdPartialEq for BytesWIDTH {
        type Mask = MaskWIDTH;
        fn simd_eq(self, other: Self) -> Self::Mask {
            MaskWIDTH { lanes: ::core::array::from_fn(|i| -((self.bytes[i] == other.bytes[i]) as i8)) }
        }
        fn simd_ne(self, other: Self) -> Self::Mask {
            MaskWIDTH { lanes: ::core::array::from_fn(|i| -((self.bytes[i] != other.bytes[i]) as i8)) }
        }
    }
"#;

#[derive(Default)]
struct Support {
    chunk: bool,
    short: bool,
    wide: bool,
    compare: bool,
    halves: bool,
    words: bool,
    convert: bool,
    shared: bool,
    prelude: Option<prelude::Prelude>,
}

impl Support {
    fn accepts(&mut self, module: &str, tree: &UseTree, shared: bool) -> bool {
        let ident = match tree {
            UseTree::Group(g) => {
                return !g.items.is_empty()
                    && g.items.iter().all(|t| self.accepts(module, t, shared));
            }
            UseTree::Name(n) => &n.ident,
            UseTree::Rename(r) => &r.ident,
            _ => return false,
        };
        if shared && shared::accepts(module, &forward::name(ident)) {
            self.shared = true;
            return true;
        }
        match (module, forward::name(ident).as_str()) {
            ("slice", "chunk_at_mut") => self.chunk = true,
            ("simd" | "prelude", "u8x16") => self.short = true,
            ("simd" | "prelude", "u8x32") => self.wide = true,
            ("simd" | "prelude", "u16x8") => self.halves = true,
            ("simd" | "prelude", "u32x8") => self.words = true,
            ("simd", "ToBytes") => self.convert = true,
            ("cmp" | "prelude", "SimdPartialEq") => self.compare = true,
            _ => return false,
        }
        true
    }

    fn import(&mut self, item: &ItemUse, shared: bool) -> Option<(Range<usize>, &'static str)> {
        if !item.attrs.is_empty() || !matches!(item.vis, Visibility::Inherited) {
            return None;
        }
        let UseTree::Path(root) = &item.tree else {
            return None;
        };
        if forward::name(&root.ident) != "core" {
            return None;
        }
        let UseTree::Path(first) = &*root.tree else {
            return None;
        };
        let prefix = match (forward::name(&first.ident).as_str(), &*first.tree) {
            ("simd", UseTree::Path(child))
                if matches!(
                    forward::name(&child.ident).as_str(),
                    "prelude" | "cmp" | "num"
                ) =>
            {
                child
            }
            ("slice" | "simd", _) => first,
            _ => return None,
        };
        let mut support = Self::default();
        if !support.accepts(&forward::name(&prefix.ident), &prefix.tree, shared)
            || (support.shared && support.local())
        {
            return None;
        }
        self.shared |= support.shared;
        self.chunk |= support.chunk;
        self.short |= support.short;
        self.wide |= support.wide;
        self.compare |= support.compare;
        self.halves |= support.halves;
        self.words |= support.words;
        self.convert |= support.convert;
        let start = item.leading_colon.as_ref().map_or_else(
            || root.ident.span().byte_range().start,
            |colon| colon.spans[0].byte_range().start,
        );
        let target = if support.shared {
            "crate::__rr_lanes"
        } else {
            "self::__rr_byte_lanes"
        };
        Some((start..prefix.ident.span().byte_range().end, target))
    }

    fn local(&self) -> bool {
        self.chunk
            || self.short
            || self.wide
            || self.compare
            || self.halves
            || self.words
            || self.convert
            || self.prelude.as_ref().is_some_and(|p| p.signed || p.quads)
    }

    fn install(&self, out: &mut String) {
        out.push_str("\n#[allow(dead_code)]\nmod __rr_byte_lanes {\n");
        if self.chunk {
            out.push_str(CHUNK);
        }
        let short = self.short || self.convert && self.halves;
        let wide = self.wide || self.convert && self.words;
        if short || wide || self.compare {
            out.push_str(COMPARE);
        }
        for (used, width) in [(short, "16"), (wide, "32")] {
            if used {
                out.push_str(&VECTOR.replace("WIDTH", width));
            }
        }
        words::install(out, self.halves, self.words, self.convert);
        if let Some(selected) = &self.prelude {
            if selected.quads {
                out.push_str(prelude::QUADS);
            }
            if selected.signed {
                out.push_str(prelude::SIGNED);
            }
        }
        out.push_str("}\n");
    }
}

fn glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Path(p) => glob(&p.tree),
        UseTree::Group(g) => g.items.iter().any(glob),
        UseTree::Glob(_) => true,
        _ => false,
    }
}

pub(super) fn adapt(rust: &mut String, shared: &mut bool) -> Result<usize> {
    if ![
        "chunk_at_mut",
        "u8x16",
        "u8x32",
        "u16x8",
        "u32x8",
        "u64x4",
        "u16x32",
        "i16x32",
        "f32x8",
        "mask32x8",
        "Simd",
        "Select",
        "StdFloat",
    ]
    .iter()
    .any(|name| rust.contains(name))
    {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    if file
        .attrs
        .iter()
        .any(|a| a.path().is_ident("no_implicit_prelude") || a.path().is_ident("no_std"))
        || file.items.iter().any(|item| {
            forward::defined_names(item)
                .iter()
                .any(|n| n == "core" || n == "std")
                || matches!(item, Item::Macro(_))
        })
    {
        return Ok(0);
    }
    // Conversions involving byte vectors and halves continue to use their
    // local word type. Other 32-bit lanes must agree across the whole crate.
    let mut local = Support::default();
    for item in &file.items {
        if let Item::Use(u) = item {
            local.import(u, false);
        }
    }
    let use_shared = !(local.short || local.wide || local.halves || local.convert);
    let mut support = Support::default();
    let mut edits = Vec::new();
    for item in &file.items {
        if let Item::Use(u) = item {
            if glob(&u.tree) {
                let Some(selected) = prelude::select(&file) else {
                    return Ok(0);
                };
                let mut span = u.tree.span().byte_range();
                if let Some(colon) = u.leading_colon {
                    span.start = colon.spans[0].byte_range().start;
                }
                if selected.shared && !use_shared {
                    return Ok(0);
                }
                support.shared |= selected.shared;
                edits.push((span, selected.replacement.clone()));
                support.prelude = Some(selected);
            } else if let Some((prefix, target)) = support.import(u, use_shared) {
                edits.push((prefix, target.to_owned()));
            }
        }
    }
    if edits.is_empty()
        || !(support.shared
            || support.chunk
            || support.short
            || support.wide
            || support.halves
            || support.words
            || support.prelude.is_some())
    {
        return Ok(0);
    }
    if support.convert && !(support.halves || support.words) {
        return Ok(0);
    }
    if support.compare && !(support.short || support.wide) {
        return Ok(0);
    }
    if rust.contains(MODULE) || edits.len() > 1024 {
        return Err(Diagnostic::new(
            "byte-lanes",
            "reserved helper name or excessive byte lane imports",
        ));
    }
    let mut output = String::new();
    let mut start = 0;
    let invalid = || Diagnostic::new("byte-lanes", "invalid byte lane import span");
    for (edit, replacement) in &edits {
        output.push_str(rust.get(start..edit.start).ok_or_else(invalid)?);
        output.push_str(replacement);
        start = edit.end;
    }
    output.push_str(rust.get(start..).ok_or_else(invalid)?);
    if support.local() {
        support.install(&mut output);
    }
    *shared |= support.shared;
    *rust = output;
    Ok(edits.len())
}
