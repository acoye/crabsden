//! Resolve explicit block-local directory imports before ordinary path lookup.
//! The selected operations still need a locked dependency and a checked loop.
use super::*;
use syn::{Block, Stmt, UseTree};

impl Rewriter<'_, '_> {
    pub(super) fn import_directory(&mut self, block: &mut Block) -> Result<()> {
        let mut items = block
            .stmts
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s, Stmt::Item(_)));
        let Some((pos, Stmt::Item(Item::Use(u)))) = items.next() else {
            return Ok(());
        };
        let UseTree::Path(root) = &u.tree else {
            return Ok(());
        };
        let UseTree::Path(fs) = &*root.tree else {
            return Ok(());
        };
        if root.ident != "rustix" || fs.ident != "fs" {
            return Ok(());
        }
        if items.next().is_some()
            || !u.attrs.is_empty()
            || !matches!(u.vis, Visibility::Inherited)
            || self.local("rustix", false)
            || self.index.bound(self.module, "rustix")
            || self.scopes.iter().any(|s| s.variants.is_some())
        {
            return Err(filesystem::invalid());
        }
        let imports = match &*fs.tree {
            UseTree::Group(g) => g.items.iter().collect::<Vec<_>>(),
            leaf => vec![leaf],
        };
        let mut bindings = BTreeMap::new();
        for leaf in imports {
            let (ty, alias) = match leaf {
                UseTree::Name(t) => (&t.ident, &t.ident),
                UseTree::Rename(t) => (&t.ident, &t.rename),
                _ => return Err(filesystem::invalid()),
            };
            let key = name(alias);
            if !(ty == "Dir" || ty == "FileType")
                || !key.starts_with(char::is_uppercase)
                || forward::validate::prelude(&key)
                || self.local(&key, false)
                || self.index.bound(self.module, &key)
                || self.scopes.iter().any(|s| s.directory.contains_key(&key))
                || bindings.insert(key, ty.clone()).is_some()
            {
                return Err(filesystem::invalid());
            }
        }
        if !bindings.is_empty() {
            self.scope().directory = bindings;
            block.stmts.remove(pos);
        }
        Ok(())
    }

    pub(super) fn qualify_directory(&self, path: &mut Path) -> Result<()> {
        if path.leading_colon.is_some() {
            return Ok(());
        }
        let Some(segment) = path.segments.first() else {
            return Ok(());
        };
        let first = name(&segment.ident);
        if let Some(ty) = self
            .scopes
            .iter()
            .rev()
            .find_map(|s| s.directory.get(&first))
        {
            if path.segments.len() != 2 || !segment.arguments.is_none() || self.local(&first, false)
            {
                return Err(filesystem::invalid());
            }
            let member = &path.segments[1];
            *path = syn::parse_quote!(::rustix::fs::#ty::#member);
        }
        Ok(())
    }
}
