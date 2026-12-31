//! Unix operations shared by Rust and Rattle. Keep extensions
//! separate from inherent methods, especially the two meanings of mode().
use super::{DataType, Expr, Item, Receiver, SourceScope, Validator, name};
use crate::forward::import_paths;
use proc_macro2::Span;
use syn::{ExprCall, ExprMethodCall, ExprPath, spanned::Spanned};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Extension {
    Metadata,
    Permissions,
    OsString,
}

fn unix_item(path: &[String]) -> Option<&str> {
    match path {
        [root, os, unix, fs, item]
            if root == "std" && os == "os" && unix == "unix" && fs == "fs" =>
        {
            Some(item)
        }
        _ => None,
    }
}

pub(super) fn supported(path: &[String]) -> bool {
    unix_item(path) == Some("symlink") || Extension::import(path).is_some()
}

pub(crate) fn unix_member(method: &str) -> bool {
    [
        Extension::Metadata,
        Extension::Permissions,
        Extension::OsString,
    ]
    .iter()
    .any(|ext| ext.members().contains(&method))
}

impl Extension {
    pub(super) fn import(path: &[String]) -> Option<Self> {
        if path == ["std", "os", "unix", "ffi", "OsStringExt"] {
            return Some(Self::OsString);
        }
        match unix_item(path)? {
            "MetadataExt" => Some(Self::Metadata),
            "PermissionsExt" => Some(Self::Permissions),
            _ => None,
        }
    }

    pub(super) fn members(self) -> &'static [&'static str] {
        match self {
            Self::Metadata => &[
                "dev",
                "ino",
                "mode",
                "size",
                "mtime",
                "mtime_nsec",
                "ctime",
                "ctime_nsec",
                "nlink",
                "uid",
                "gid",
                "rdev",
                "blksize",
                "blocks",
                "atime",
                "atime_nsec",
            ],
            Self::Permissions => &["from_mode", "mode", "set_mode"],
            Self::OsString => &["from_vec"],
        }
    }
}

impl Validator<'_, '_> {
    pub(super) fn review_unix(&mut self, path: &[String], span: Span) {
        if Extension::import(path) == Some(Extension::OsString) {
            self.review_os_string();
            return;
        }
        self.review_filesystem(span);
        match unix_item(path) {
            Some("PermissionsExt") => self.review_permissions(),
            Some("symlink") => {
                self.checked.obligations.insert(
                    "Review symbolic link creation, including relative targets, parent directory races and whether later lookups can escape the intended directory.".into(),
                );
            }
            _ => {}
        }
    }

    fn review_os_string(&mut self) {
        self.checked.obligations.insert(
            "Preserve raw Unix argument bytes, including values that are not UTF-8. Review NUL handling at process and filesystem boundaries.".into(),
        );
    }

    // The dependency index is keyed by method. Inspect the actual use
    // branch too, so importing either trait cannot unlock the other.
    fn unix_imported(&self, ext: Extension, member: &str) -> bool {
        self.scopes
            .iter()
            .any(|s| s.items.unix_traits.contains(&ext))
            || self.program.extensions.get(member).is_some_and(|indices| {
                indices.iter().any(|&i| {
                    let Item::Use(item) = &self.program.file.items[i] else {
                        return false;
                    };
                    let mut found = false;
                    import_paths(&item.tree, Vec::new(), &mut |path, _| {
                        found |= Extension::import(path) == Some(ext);
                    });
                    found
                })
            })
    }

    fn require_unix_trait(&mut self, ext: Extension, member: &str, span: Span) {
        if self.trait_conflict(member) {
            self.reject(
                "ambiguous-method",
                "a local trait can change Unix extension dispatch",
                span,
            );
        } else if !self.unix_imported(ext, member) {
            self.reject(
                "unresolved-method",
                "expected a matching Unix extension trait import",
                span,
            );
        }
        self.checked.members.insert(member.to_owned());
        if ext == Extension::OsString {
            self.review_os_string();
            return;
        }
        self.review_filesystem(span);
        if ext == Extension::Permissions {
            self.review_permissions();
        }
    }

    pub(super) fn unix_method(&mut self, call: &ExprMethodCall, method: &str) -> bool {
        if self.program.scope == SourceScope::Crate || !unix_member(method) {
            return false;
        }
        let receiver = match self.receiver(&call.receiver) {
            Some(Receiver::Value(DataType::Metadata)) => Some(Extension::Metadata),
            Some(Receiver::Value(DataType::Permissions)) => Some(Extension::Permissions),
            _ => None,
        };
        let span = call.method.span();
        if let Some(ext) = receiver.filter(|ext| ext.members().contains(&method)) {
            if method == "from_mode"
                || call.turbofish.is_some()
                || call.args.len() != usize::from(method == "set_mode")
            {
                self.reject(
                    "unresolved-method",
                    "invalid Unix filesystem method arguments",
                    span,
                );
            }
            self.require_unix_trait(ext, method, span);
            return true;
        }
        // Do not let the generic extension fallback grant a method solely
        // because a matching trait was imported for some other receiver.
        if self.program.extensions.contains_key(method)
            || self.scopes.iter().any(|s| s.extensions.contains(method))
        {
            self.reject(
                "unresolved-method",
                "expected a concrete Unix filesystem receiver",
                span,
            );
            return true;
        }
        false
    }

    fn os_string_constructor(&self, path: &ExprPath) -> bool {
        if !path
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "from_vec")
        {
            return false;
        }
        let owner = match &path.qself {
            None => &path.path,
            Some(q) if q.position == 0 && path.path.segments.len() == 1 => {
                let syn::Type::Path(ty) = &*q.ty else {
                    return false;
                };
                if ty.qself.is_some() {
                    return false;
                }
                &ty.path
            }
            _ => return false,
        };
        let mut parts: Vec<_> = owner.segments.iter().map(|s| name(&s.ident)).collect();
        if path.qself.is_none() {
            parts.pop();
        }
        !self.shadowed_std(owner)
            && self
                .expand_alias(&parts, self.scopes.len())
                .is_some_and(|p| p == ["std", "ffi", "OsString"])
    }

    pub(super) fn unix_constructor(&mut self, path: &ExprPath) {
        if self.program.scope != SourceScope::Crate && self.os_string_constructor(path) {
            if path.path.segments.iter().any(|s| !s.arguments.is_none()) {
                self.reject(
                    "unresolved-path",
                    "from_vec takes no type arguments",
                    path.span(),
                );
            }
            self.require_unix_trait(Extension::OsString, "from_vec", path.span());
            return;
        }
        if self.program.scope != SourceScope::Crate
            && path
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "from_mode")
            && let Some((DataType::Permissions, _)) = self.data_member(path)
        {
            if path.path.segments.iter().any(|s| !s.arguments.is_none()) {
                self.reject(
                    "unresolved-path",
                    "from_mode takes no type arguments",
                    path.span(),
                );
            }
            self.require_unix_trait(Extension::Permissions, "from_mode", path.span());
        }
    }

    pub(super) fn unix_call(&mut self, call: &ExprCall) {
        let mut func = &*call.func;
        while let Expr::Paren(p) = func {
            func = &p.expr;
        }
        let Expr::Path(p) = func else { return };
        let path = &p.path;
        if self.os_string_constructor(p) && call.args.len() != 1 {
            self.reject("unresolved-path", "from_vec takes one argument", p.span());
            return;
        }
        if path.segments.last().is_some_and(|s| s.ident == "from_mode")
            && let Some((DataType::Permissions, _)) = self.data_member(p)
        {
            if call.args.len() != 1 {
                self.reject("unresolved-path", "from_mode takes one argument", p.span());
            }
            return;
        }
        if p.qself.is_some() || self.shadowed_std(path) {
            return;
        }
        let parts: Vec<_> = path.segments.iter().map(|s| name(&s.ident)).collect();
        if matches!(parts.as_slice(), [id] if self.scopes.iter().any(|s|
            s.values.contains(id) || s.items.has_value(id)))
        {
            return;
        }
        if self
            .expand_alias(&parts, self.scopes.len())
            .as_deref()
            .and_then(unix_item)
            == Some("symlink")
            && (call.args.len() != 2 || path.segments.iter().any(|s| !s.arguments.is_none()))
        {
            self.reject(
                "unresolved-path",
                "expected two paths and no explicit symlink type arguments",
                p.span(),
            );
        }
    }
}
