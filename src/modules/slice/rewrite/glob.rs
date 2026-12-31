//! A block-local enum glob brings only constructors into scope. Resolve its
//! owner before removing the import, then route qualified references through
//! the normal visibility, dependency, alias and flattening checks.
use super::*;
use syn::{Block, Fields, Stmt, UseTree};

pub(super) struct Variants {
    owner: Path,
    // A bare identifier pattern denotes a constant only for unit variants.
    units: BTreeMap<String, bool>,
}

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "glob-import",
        "expected one unambiguous block import of unconditional enum variants",
    )
}

impl Rewriter<'_, '_> {
    pub(super) fn import_variants(&mut self, block: &mut Block) -> Result<()> {
        // A second item may shadow either a variant or its owner throughout
        // the block, even where it appears textually after the reference.
        let Some(pos) = block.stmts.iter().position(
            |stmt| matches!(stmt, Stmt::Item(Item::Use(u)) if forward::has_glob(&u.tree)),
        ) else {
            if self.scopes.iter().any(|s| s.variants.is_some())
                && block.stmts.iter().any(|s| matches!(s, Stmt::Item(_)))
            {
                return Err(invalid());
            }
            return Ok(());
        };
        let Stmt::Item(Item::Use(u)) = &block.stmts[pos] else {
            unreachable!()
        };
        if self.scopes.iter().any(|s| s.variants.is_some())
            || block
                .stmts
                .iter()
                .filter(|s| matches!(s, Stmt::Item(_)))
                .count()
                != 1
            || !u.attrs.is_empty()
            || u.leading_colon.is_some()
            || !matches!(u.vis, Visibility::Inherited)
        {
            return Err(invalid());
        }
        let mut tree = &u.tree;
        let mut path = vec![];
        while let UseTree::Path(p) = tree {
            path.push(p.ident.clone());
            tree = &p.tree;
        }
        let root = path.first().ok_or_else(invalid)?;
        if !matches!(tree, UseTree::Glob(_)) || self.local(&name(root), false) {
            return Err(invalid());
        }
        let found = self
            .index
            .find(self.module, &path, false, &mut self.closure.modules)?;
        let units = match found.target {
            Target::Item(id) if found.path.len() == 1 => {
                let Item::Enum(e) = self.index.item(&id) else {
                    return Err(invalid());
                };
                if !e.attrs.iter().all(|a| {
                    a.path().is_ident("doc")
                        || (a.path().is_ident("derive")
                            && forward::validate::standard_derives(a).is_some())
                }) {
                    return Err(invalid());
                }
                let mut units = BTreeMap::new();
                for v in &e.variants {
                    if !v.attrs.iter().all(|a| a.path().is_ident("doc"))
                        || v.fields.iter().any(|f| !f.attrs.is_empty())
                        || matches!(v.fields, Fields::Named(_))
                        || units
                            .insert(name(&v.ident), matches!(v.fields, Fields::Unit))
                            .is_some()
                    {
                        return Err(invalid());
                    }
                }
                units
            }
            Target::Standard => self.json_glob_variants(&found.path)?,
            _ => return Err(invalid()),
        };
        if units.is_empty()
            || units.keys().any(|key| {
                self.index.bound(self.module, key)
                    || self.local(key, true)
                    || self.local(key, false)
                    || *key == name(root)
            })
        {
            return Err(invalid());
        }
        let owner = Path {
            leading_colon: None,
            segments: path.into_iter().map(PathSegment::from).collect(),
        };
        self.scope().variants = Some(Variants { owner, units });
        block.stmts.remove(pos);
        Ok(())
    }

    fn variant(&self, id: &Ident) -> Option<(&Path, bool)> {
        let variants = self.scopes.iter().rev().find_map(|s| s.variants.as_ref())?;
        Some((&variants.owner, *variants.units.get(&name(id))?))
    }

    pub(super) fn qualify_variant(&self, path: &mut Path, qualified: bool) -> Result<()> {
        if path.leading_colon.is_none()
            && let Some(first) = path.segments.first()
            && let Some((owner, _)) = self.variant(&first.ident)
        {
            if qualified || path.get_ident().is_none() {
                return Err(invalid());
            }
            let variant = first.ident.clone();
            *path = syn::parse_quote!(#owner::#variant);
        }
        Ok(())
    }

    pub(super) fn variant_pattern(&self, pat: &mut Pat) -> Result<bool> {
        let Pat::Ident(p) = pat else { return Ok(false) };
        let Some((_, unit)) = self.variant(&p.ident) else {
            return Ok(false);
        };
        if !unit || p.by_ref.is_some() || p.mutability.is_some() || p.subpat.is_some() {
            return Err(invalid());
        }
        *pat = Pat::Path(syn::ExprPath {
            attrs: p.attrs.clone(),
            qself: None,
            path: p.ident.clone().into(),
        });
        Ok(true)
    }
}
