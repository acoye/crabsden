//! Standard values whose namespaces also contain operations outside the
//! selection profile. Keep the associated-path and method lists together.
use super::{Validator, host::Api, name, sync::Kind};
use syn::{Expr, GenericArgument, Pat, Path, PathArguments, Type, TypeParamBound};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DataType {
    File,
    OpenOptions,
    BufferedStream,
    StandardInput,
    StandardOutput,
    FilePath,
    Metadata,
    FileType,
    DirEntry,
    Permissions,
    Duration,
    Instant,
    SystemTime,
    SystemTimeError,
    Epoch,
    Ipv4,
    Ipv6,
    AddrParseError,
    Arc,
    Sync(Kind),
    Waker,
}

impl DataType {
    pub fn from_path(path: &[String]) -> Option<Self> {
        let [root, module, item, ..] = path else {
            return None;
        };
        match (root.as_str(), module.as_str(), item.as_str()) {
            ("std", "fs", "File") => Some(Self::File),
            ("std", "fs", "OpenOptions") => Some(Self::OpenOptions),
            ("std", "io", "BufReader" | "BufWriter") => Some(Self::BufferedStream),
            ("std", "io", "Stdin") => Some(Self::StandardInput),
            ("std", "io", "Stdout" | "Stderr") => Some(Self::StandardOutput),
            ("std", "fs", "Metadata") => Some(Self::Metadata),
            ("std", "fs", "FileType") => Some(Self::FileType),
            ("std", "fs", "DirEntry") => Some(Self::DirEntry),
            ("std", "fs", "Permissions") => Some(Self::Permissions),
            ("core" | "std", "time", "Duration") => Some(Self::Duration),
            ("std", "time", "Instant") => Some(Self::Instant),
            ("std", "time", "SystemTime") => Some(Self::SystemTime),
            ("std", "time", "SystemTimeError") => Some(Self::SystemTimeError),
            ("std", "time", "UNIX_EPOCH") => Some(Self::Epoch),
            ("std", "net", "Ipv4Addr") => Some(Self::Ipv4),
            ("std", "net", "Ipv6Addr") => Some(Self::Ipv6),
            ("std", "net", "AddrParseError") => Some(Self::AddrParseError),
            ("std", "sync", "Arc") => Some(Self::Arc),
            ("std", "sync", item) => Kind::from_name(item).map(Self::Sync),
            ("std" | "core", "task", "Waker") => Some(Self::Waker),
            _ => None,
        }
    }

    pub fn supports(self, suffix: &[String]) -> bool {
        let member = match suffix {
            [] => return true,
            [member] => member.as_str(),
            _ => return false,
        };
        self.methods().contains(&member)
            || match self {
                Self::File => matches!(member, "open" | "create" | "create_new" | "options"),
                Self::OpenOptions => member == "new",
                Self::Permissions => member == "from_mode",
                Self::BufferedStream => matches!(member, "new" | "with_capacity"),
                Self::Sync(kind) => kind.associated(member),
                Self::Duration => matches!(
                    member,
                    "ZERO"
                        | "MAX"
                        | "new"
                        | "default"
                        | "from_secs"
                        | "from_millis"
                        | "from_micros"
                        | "from_nanos"
                ),
                Self::Instant => member == "now",
                Self::SystemTime => matches!(member, "now" | "UNIX_EPOCH"),
                Self::Ipv4 | Self::Ipv6 => {
                    matches!(member, "new" | "LOCALHOST" | "UNSPECIFIED")
                        || (self == Self::Ipv4 && member == "BROADCAST")
                }
                Self::Arc => matches!(
                    member,
                    "new"
                        | "clone"
                        | "as_ref"
                        | "get_mut"
                        | "make_mut"
                        | "into_inner"
                        | "try_unwrap"
                        | "unwrap_or_clone"
                        | "strong_count"
                        | "weak_count"
                        | "ptr_eq"
                ),
                Self::Waker => matches!(member, "noop" | "clone"),
                _ => false,
            }
    }

    pub fn methods(self) -> &'static [&'static str] {
        match self {
            Self::File => &[
                "metadata",
                "try_clone",
                "sync_all",
                "sync_data",
                "set_permissions",
                "set_len",
            ],
            Self::OpenOptions => &[
                "read",
                "write",
                "append",
                "truncate",
                "create",
                "create_new",
                "open",
            ],
            Self::BufferedStream => &["get_ref", "get_mut", "into_inner", "buffer", "capacity"],
            Self::StandardInput => &["lock", "read_line", "lines"],
            Self::StandardOutput => &["lock"],
            Self::FilePath => &[
                "exists",
                "try_exists",
                "is_file",
                "is_dir",
                "is_symlink",
                "metadata",
                "symlink_metadata",
                "read_dir",
                "read_link",
                "canonicalize",
            ],
            Self::Sync(kind) => kind.methods(),
            Self::Metadata => &[
                "len",
                "is_file",
                "is_dir",
                "is_symlink",
                "file_type",
                "permissions",
                "created",
                "accessed",
                "modified",
            ],
            Self::FileType => &["is_file", "is_dir", "is_symlink"],
            Self::DirEntry => &["file_name", "path", "file_type", "metadata"],
            Self::Permissions => &["readonly", "set_readonly"],
            Self::Duration => &[
                "is_zero",
                "as_secs",
                "as_millis",
                "as_micros",
                "as_nanos",
                "subsec_millis",
                "subsec_micros",
                "subsec_nanos",
                "checked_add",
                "checked_sub",
                "checked_mul",
                "checked_div",
                "saturating_add",
                "saturating_sub",
                "saturating_mul",
                "abs_diff",
            ],
            Self::Instant => &[
                "elapsed",
                "duration_since",
                "checked_duration_since",
                "saturating_duration_since",
                "checked_add",
                "checked_sub",
            ],
            Self::SystemTime => &["elapsed", "duration_since", "checked_add", "checked_sub"],
            Self::Ipv4 => &[
                "octets",
                "is_unspecified",
                "is_loopback",
                "is_private",
                "is_link_local",
                "is_documentation",
                "is_multicast",
                "is_broadcast",
            ],
            Self::Ipv6 => &[
                "octets",
                "segments",
                "is_unspecified",
                "is_loopback",
                "is_multicast",
            ],
            Self::SystemTimeError => &["duration"],
            Self::Waker => &["wake", "wake_by_ref", "will_wake"],
            Self::Epoch | Self::Arc | Self::AddrParseError => &[],
        }
    }

    // Both UFCS and receiver syntax can read a clock. Operations on two
    // existing timestamps and references to the epoch are pure.
    pub(super) fn clock(self, member: &str) -> Option<Api> {
        match (self, member) {
            (Self::Instant, "now" | "elapsed") => Some(Api::MonotonicClock),
            (Self::SystemTime, "now" | "elapsed") => Some(Api::WallClock),
            _ => None,
        }
    }
}

// Type aliases and <Type>::member paths can wrap the type in parentheses.
pub(in crate::forward) fn type_path(mut ty: &Type) -> Option<Vec<String>> {
    while let Type::Paren(inner) = ty {
        ty = &inner.elem;
    }
    let Type::Path(path) = ty else { return None };
    path.qself
        .is_none()
        .then(|| path.path.segments.iter().map(|s| name(&s.ident)).collect())
}

fn first_type_argument(p: &syn::TypePath, arity: usize) -> Option<&Type> {
    let mut segments = p.path.segments.iter();
    let PathArguments::AngleBracketed(args) = &segments.next_back()?.arguments else {
        return None;
    };
    if p.qself.is_some()
        || segments.any(|s| !s.arguments.is_none())
        || args.args.len() != arity
        || !args
            .args
            .iter()
            .all(|arg| matches!(arg, GenericArgument::Type(_)))
    {
        return None;
    }
    let GenericArgument::Type(first) = args.args.first()? else {
        return None;
    };
    Some(first)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Receiver {
    ThreadCell,
    ThreadRefCell,
    ThreadScope,
    ThreadBuilder,
    Thread,
    JoinHandle,
    Channel(super::channel::End),
    ChannelPair(super::channel::End),
    Deque,
    OrderedMap,
    Vector(Option<DataType>),
    Option,
    Unsigned,
    Signed,
    Float,
    Slice,
    UnsignedSlice,
    Text,
    Formatter,
    Value(DataType),
    Shared(Kind),
    Record(usize),
    Items(DataType),
    Directory,
    EntryResult,
}

pub(super) fn method(id: &str) -> bool {
    !super::standard_method(id)
        && [
            DataType::File,
            DataType::OpenOptions,
            DataType::BufferedStream,
            DataType::FilePath,
            DataType::Metadata,
            DataType::FileType,
            DataType::DirEntry,
            DataType::Permissions,
            DataType::Duration,
            DataType::Instant,
            DataType::SystemTime,
            DataType::SystemTimeError,
            DataType::Ipv4,
            DataType::Ipv6,
            DataType::Waker,
        ]
        .iter()
        .any(|data| data.methods().contains(&id))
}

impl Validator<'_, '_> {
    // Only direct local functions supply return type evidence. Exclude
    // closures, methods and declarations hidden behind block bindings.
    fn local_function(&self, path: &Path) -> Option<&syn::ItemFn> {
        if path.leading_colon.is_some() || path.segments.iter().any(|s| !s.arguments.is_none()) {
            return None;
        }
        let id = name(&path.segments.last()?.ident);
        let direct = path.segments.len() == 1
            && !self.inherited(&id)
            && !self.scopes.iter().any(|s| {
                s.values.contains(&id) || s.items.has_value(&id) || s.imports.contains(&id)
            });
        if !direct
            && !(path.segments.len() == 2
                && matches!(name(&path.segments[0].ident).as_str(), "self" | "crate"))
        {
            return None;
        }
        let &[index] = self.program.bindings.get(&id)?.as_slice() else {
            return None;
        };
        let syn::Item::Fn(f) = &self.program.file.items[index] else {
            return None;
        };
        Some(f)
    }

    fn returns_vector(&self, path: &Path) -> bool {
        let Some(f) = self.local_function(path) else {
            return false;
        };
        matches!(&f.sig.output, syn::ReturnType::Type(_, ty)
            if matches!(self.declared_receiver(ty, 0, Some(&f.sig.generics), 0), Some(Receiver::Vector(_))))
    }

    // Resolve the return type in the declaration's module, never using a
    // caller-local type alias. Only a genuine Result can supply its Ok type.
    fn local_type(&self, p: &syn::TypePath) -> Option<(usize, &syn::Item)> {
        if p.qself.is_some() || p.path.leading_colon.is_some() {
            return None;
        }
        let mut segments = p.path.segments.iter();
        let id = name(&segments.next_back()?.ident);
        if segments.len() > 1
            || segments.any(|s| {
                !s.arguments.is_none() || !matches!(name(&s.ident).as_str(), "self" | "crate")
            })
        {
            return None;
        }
        let &[index] = self.program.bindings.get(&id)?.as_slice() else {
            return None;
        };
        Some((index, &self.program.file.items[index]))
    }

    fn result_ok<'a>(&self, ty: &'a Type) -> Option<&'a Type> {
        let Type::Path(p) = ty else { return None };
        let parts = type_path(ty)?;
        let head = parts.first()?;
        if p.path.leading_colon.is_none()
            && (self.program.bindings.contains_key(head) || self.inherited(head))
        {
            return None;
        }
        match parts.as_slice() {
            [id] if id == "Result" && p.path.leading_colon.is_none() => {}
            [root, module, id]
                if matches!(root.as_str(), "core" | "std")
                    && module == "result"
                    && id == "Result" => {}
            _ => return None,
        }
        first_type_argument(p, 2)
    }

    fn record_success(&self, path: &Path, arity: usize) -> Option<Receiver> {
        let sig = &self.local_function(path)?.sig;
        if sig.inputs.len() != arity || sig.asyncness.is_some() || !sig.generics.params.is_empty() {
            return None;
        }
        let syn::ReturnType::Type(_, output) = &sig.output else {
            return None;
        };
        let ok = if let Some(ok) = self.result_ok(output) {
            ok
        } else {
            // A one-parameter alias must pass that same parameter directly
            // to Result's first slot. Never infer from an alias name alone.
            let Type::Path(p) = &**output else {
                return None;
            };
            let (_, syn::Item::Type(alias)) = self.local_type(p)? else {
                return None;
            };
            let param = &alias.generics.type_params().next()?.ident;
            if alias.generics.params.len() != 1
                || matches!(name(param).as_str(), "std" | "core" | "Result")
                || self.result_ok(&alias.ty)? != &syn::parse_quote!(#param)
            {
                return None;
            }
            first_type_argument(p, 1)?
        };
        let Type::Path(p) = ok else { return None };
        let (index, syn::Item::Struct(record)) = self.local_type(p)? else {
            return None;
        };
        (record.generics.params.is_empty() && p.path.segments.last()?.arguments.is_none())
            .then_some(Receiver::Record(index))
    }

    pub(super) fn retain_callback(&self, call: &syn::ExprMethodCall) -> Option<Receiver> {
        if call.method != "retain"
            || call.turbofish.is_some()
            || call.args.len() != 1
            || self.trait_conflict("retain")
        {
            return None;
        }
        let Receiver::Vector(Some(value)) = self.receiver(&call.receiver)? else {
            return None;
        };
        Some(Receiver::Value(value))
    }

    pub(super) fn collection_method(&mut self, call: &syn::ExprMethodCall, method: &str) -> bool {
        let arity = match method {
            "push_front" | "push_back"
                if self.receiver(&call.receiver) == Some(Receiver::Deque) =>
            {
                1
            }
            "pop_front" | "pop_back" if self.receiver(&call.receiver) == Some(Receiver::Deque) => 0,
            "splice" if matches!(self.receiver(&call.receiver), Some(Receiver::Vector(_))) => 2,
            "min_by_key" if self.ordered_input(&call.receiver) => 1,
            _ => return false,
        };
        let span = call.method.span();
        if call.turbofish.is_some() || call.args.len() != arity {
            self.reject(
                "unresolved-method",
                "invalid collection method arguments",
                span,
            );
        }
        if self.trait_conflict(method) {
            self.reject(
                "ambiguous-method",
                "a local trait can change collection method dispatch",
                span,
            );
        }
        if method == "splice" {
            self.obligation("safety", span, "justify splice bounds and completion of the replacement iterator when the splice is dropped");
        }
        if method == "min_by_key" {
            if self.total {
                self.reject(
                    "totality-iterator",
                    "the iterator minimum is partial in Rattle",
                    span,
                );
            }
            self.checked.obligations.insert("Check iterator order, the first minimum on ties and the key callback's effects and panics.".into());
        }
        self.checked.needs_std = true;
        true
    }

    // Infer only an iterator over a declared collection. A method named
    // iter or filter on an arbitrary type cannot establish Iterator dispatch.
    fn ordered_input(&self, receiver: &Expr) -> bool {
        let Expr::MethodCall(last) = receiver else {
            return false;
        };
        let iter = if last.method == "filter"
            && last.args.len() == 1
            && last.turbofish.is_none()
            && !self.trait_conflict("filter")
        {
            let Expr::MethodCall(iter) = &*last.receiver else {
                return false;
            };
            iter
        } else {
            last
        };
        iter.method == "iter"
            && iter.turbofish.is_none()
            && iter.args.is_empty()
            && !self.trait_conflict("iter")
            && matches!(
                self.receiver(&iter.receiver),
                Some(
                    Receiver::OrderedMap
                        | Receiver::Vector(_)
                        | Receiver::Slice
                        | Receiver::UnsignedSlice
                )
            )
    }

    // A name imported from std::io can be hidden by a local callable.
    // A constructor call, distinct from a handle type, has no suffix.
    fn stream_constructor(&self, path: &Path) -> Option<Receiver> {
        let parts: Vec<_> = path.segments.iter().map(|s| name(&s.ident)).collect();
        if path.segments.iter().any(|s| !s.arguments.is_none())
            || matches!(parts.as_slice(), [id] if self.scopes.iter().any(|s|
                s.values.contains(id) || s.items.has_value(id)))
        {
            return None;
        }
        let expanded = self.expand_alias(&parts, self.scopes.len())?;
        let [root, module, item] = expanded.as_slice() else {
            return None;
        };
        if root != "std" || module != "io" {
            return None;
        }
        match item.as_str() {
            "stdin" => Some(Receiver::Value(DataType::StandardInput)),
            "stdout" | "stderr" => Some(Receiver::Value(DataType::StandardOutput)),
            _ => None,
        }
    }

    // expand_alias stops at a standard root. For a relative spelling,
    // first exclude a local type or generic parameter named std.
    pub(super) fn shadowed_std(&self, path: &Path) -> bool {
        path.leading_colon.is_none()
            && path
                .segments
                .first()
                .is_some_and(|s| name(&s.ident) == "std")
            && (self.program.bindings.contains_key("std")
                || self.scopes.iter().any(|s| {
                    s.types.contains("std")
                        || s.items.types.contains("std")
                        || s.imports.contains("std")
                }))
    }

    fn data_path(&self, path: &Path) -> Option<(DataType, Option<String>)> {
        let segments: Vec<_> = path.segments.iter().map(|s| name(&s.ident)).collect();
        let expanded = self.expand_alias(&segments, self.scopes.len())?;
        // A path is a pure value. Review only the methods that actually ask
        // the filesystem, leaving path manipulation usable in total code.
        if let [root, module, item, rest @ ..] = expanded.as_slice()
            && root == "std"
            && module == "path"
            && !self.shadowed_std(path)
            && matches!(item.as_str(), "Path" | "PathBuf")
            && (rest.is_empty()
                || matches!(rest, [method] if matches!(method.as_str(), "new" | "from" | "with_capacity" | "default")))
        {
            return Some((DataType::FilePath, rest.first().cloned()));
        }
        let data = DataType::from_path(&expanded)?;
        if expanded.len() == 3
            && matches!(data, DataType::Permissions | DataType::Metadata)
            && (self.shadowed_std(path) || path.segments.iter().any(|s| !s.arguments.is_none()))
        {
            return None;
        }
        data.supports(&expanded[3..])
            .then(|| (data, expanded.get(3).cloned()))
    }

    pub(super) fn typed_receiver(&self, ty: &Type) -> Option<Receiver> {
        if let Some(value) = self.declared_receiver(ty, self.scopes.len(), None, 0) {
            return Some(value);
        }
        match ty {
            Type::Reference(r) => self
                .typed_receiver(&r.elem)
                .filter(|r| matches!(r, Receiver::Value(_))),
            Type::Path(path) if path.qself.is_none() => {
                let (data, None) = self.data_path(&path.path)? else {
                    return None;
                };
                Some(Receiver::Value(data))
            }
            Type::ImplTrait(t) => {
                let TypeParamBound::Trait(bound) = t.bounds.first()? else {
                    return None;
                };
                let segment = bound.path.segments.first()?;
                if t.bounds.len() != 1
                    || bound.path.segments.len() != 1
                    || bound.path.leading_colon.is_some()
                    || segment.ident != "IntoIterator"
                    || self.program.bindings.contains_key("IntoIterator")
                    || self.scopes.iter().any(|s| {
                        s.imports.contains("IntoIterator")
                            || s.items.types.contains("IntoIterator")
                            || s.types.contains("IntoIterator")
                    })
                {
                    return None;
                }
                let PathArguments::AngleBracketed(args) = &segment.arguments else {
                    return None;
                };
                let GenericArgument::AssocType(item) = args.args.first()? else {
                    return None;
                };
                if args.args.len() != 1 || item.ident != "Item" || !matches!(item.ty, Type::Path(_))
                {
                    return None;
                }
                let Receiver::Value(data) = self.typed_receiver(&item.ty)? else {
                    return None;
                };
                Some(Receiver::Items(data))
            }
            _ => None,
        }
    }

    pub(super) fn remember_receiver(&mut self, pat: &Pat, receiver: Receiver) {
        let pat = if let Pat::Type(t) = pat { &*t.pat } else { pat };
        if let Pat::Tuple(tuple) = pat
            && let Receiver::ChannelPair(end) = receiver
            && tuple.elems.len() == 2
        {
            self.remember_receiver(&tuple.elems[0], Receiver::Channel(end));
            self.remember_receiver(
                &tuple.elems[1],
                Receiver::Channel(super::channel::End::Receive),
            );
        }
        if let Pat::Slice(parts) = pat
            && receiver == Receiver::UnsignedSlice
        {
            for part in &parts.elems {
                self.remember_receiver(part, Receiver::Unsigned);
            }
        }
        if let Pat::Ident(binding) = pat
            && binding.subpat.is_none()
        {
            self.scope()
                .receivers
                .insert(name(&binding.ident), receiver);
        }
    }

    // Only opt into data-specific methods on simple receivers with lexical
    // evidence. A nearby import or a different argument is not evidence.
    pub(super) fn receiver(&self, expr: &Expr) -> Option<Receiver> {
        match expr {
            Expr::Lit(literal) => match &literal.lit {
                syn::Lit::Float(n) if matches!(n.suffix(), "f32" | "f64") => Some(Receiver::Float),
                syn::Lit::Int(n) if Receiver::unsigned(n.suffix()) => Some(Receiver::Unsigned),
                syn::Lit::Str(_) => Some(Receiver::Text),
                syn::Lit::ByteStr(_) => Some(Receiver::UnsignedSlice),
                _ => None,
            },
            Expr::Cast(cast) if self.typed_receiver(&cast.ty) == Some(Receiver::Float) => {
                Some(Receiver::Float)
            }
            Expr::MethodCall(call)
                if call.method == "to_radians"
                    && call.args.is_empty()
                    && call.turbofish.is_none()
                    && !self.trait_conflict("to_radians")
                    && self.receiver(&call.receiver) == Some(Receiver::Float) =>
            {
                Some(Receiver::Float)
            }
            Expr::Cast(cast) if self.typed_receiver(&cast.ty) == Some(Receiver::Unsigned) => {
                Some(Receiver::Unsigned)
            }
            Expr::Paren(p) => self.receiver(&p.expr),
            Expr::Struct(record) if record.qself.is_none() => {
                let ty = Type::Path(syn::TypePath {
                    qself: None,
                    path: record.path.clone(),
                });
                self.declared_receiver(&ty, self.scopes.len(), None, 0)
                    .filter(|kind| matches!(kind, Receiver::Record(_)))
            }
            // A for binding may carry path evidence only when every element
            // independently resolves to a borrowed standard path.
            Expr::Array(a) if !a.elems.is_empty() => {
                for item in &a.elems {
                    let Expr::Reference(r) = item else {
                        return None;
                    };
                    if r.mutability.is_some()
                        || self.receiver(&r.expr) != Some(Receiver::Value(DataType::FilePath))
                    {
                        return None;
                    }
                }
                Some(Receiver::Items(DataType::FilePath))
            }
            Expr::Field(f) => self.field_receiver(&f.base, &f.member),
            Expr::Reference(r) => self.receiver(&r.expr),
            Expr::Path(p) if p.qself.is_none() => {
                if self.option_variant(&p.path, "None") {
                    return Some(Receiver::Option);
                }
                if let Some(id) = p.path.get_ident() {
                    let id = name(id);
                    if let Some(scope) = self.scopes.iter().rev().find(|s| {
                        s.values.contains(&id) || s.items.has_value(&id) || s.imports.contains(&id)
                    }) {
                        if scope.imports.contains(&id)
                            && !scope.values.contains(&id)
                            && !scope.items.has_value(&id)
                            && matches!(self.data_path(&p.path), Some((DataType::Epoch, None)))
                        {
                            return Some(Receiver::Value(DataType::SystemTime));
                        }
                        return scope.receivers.get(&id).copied();
                    }
                    if let Some(&[index]) = self.program.bindings.get(&id).map(Vec::as_slice) {
                        match &self.program.file.items[index] {
                            syn::Item::Static(item) => {
                                return self.declared_receiver(&item.ty, 0, None, 0);
                            }
                            syn::Item::Const(item) => {
                                return self.declared_receiver(&item.ty, 0, None, 0);
                            }
                            _ => {}
                        }
                    }
                }
                match self.data_path(&p.path)? {
                    (DataType::Epoch, None) => Some(Receiver::Value(DataType::SystemTime)),
                    (data, Some(member))
                        if matches!(
                            member.as_str(),
                            "ZERO"
                                | "MAX"
                                | "UNIX_EPOCH"
                                | "LOCALHOST"
                                | "UNSPECIFIED"
                                | "BROADCAST"
                        ) =>
                    {
                        Some(Receiver::Value(data))
                    }
                    _ => None,
                }
            }
            Expr::Call(call) => {
                let Expr::Path(p) = call.func.as_ref() else {
                    return None;
                };
                if let Some(pair) = self.channel_pair(p, call.args.len()) {
                    return Some(pair);
                }
                if let Some(receiver) = self.thread_constructor(p, call.args.len()) {
                    return Some(receiver);
                }
                // temp_dir returns a PathBuf directly. current_dir and
                // current_exe produce one only on the success path.
                if call.args.is_empty() && self.temp_dir_call(p) {
                    return Some(Receiver::Value(DataType::FilePath));
                }
                if p.qself.is_none() && self.returns_vector(&p.path) {
                    return Some(Receiver::Vector(None));
                }
                if p.qself.is_none() && call.args.len() == 1 && self.option_variant(&p.path, "Some")
                {
                    return Some(Receiver::Option);
                }
                if p.qself.is_none()
                    && call.args.is_empty()
                    && let Some(receiver) = self.stream_constructor(&p.path)
                {
                    return Some(receiver);
                }
                let (data, member) = self.data_member(p)?;
                match (data, member.as_str()) {
                    (DataType::Instant | DataType::SystemTime, "now")
                    | (DataType::Ipv4 | DataType::Ipv6, "new") => Some(Receiver::Value(data)),
                    (DataType::Permissions, "from_mode") if call.args.len() == 1 => {
                        Some(Receiver::Value(data))
                    }
                    (
                        DataType::Instant,
                        "elapsed" | "duration_since" | "saturating_duration_since",
                    ) => Some(Receiver::Value(DataType::Duration)),
                    _ if p.qself.is_some() => None,
                    (DataType::Duration, member) if !data.methods().contains(&member) => {
                        Some(Receiver::Value(data))
                    }
                    (DataType::File, "options") | (DataType::OpenOptions, "new") => {
                        Some(Receiver::Value(DataType::OpenOptions))
                    }
                    (DataType::BufferedStream, "new" | "with_capacity") => {
                        Some(Receiver::Value(data))
                    }
                    (DataType::FilePath, _) => Some(Receiver::Value(data)),
                    (DataType::Sync(kind), member) if kind.associated(member) => {
                        Some(Receiver::Value(data))
                    }
                    (DataType::Arc, "new" | "clone") => self.receiver(call.args.first()?)?.shared(),
                    _ => None,
                }
            }
            Expr::MethodCall(m) => self.method_result(m, false),
            Expr::Match(m) => self.match_success(m),
            Expr::Try(t) => match &*t.expr {
                expr @ (Expr::MethodCall(_) | Expr::Call(_)) => self.success_receiver(expr),
                expr if self.receiver(expr) == Some(Receiver::EntryResult) => {
                    Some(Receiver::Value(DataType::DirEntry))
                }
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn data_member(&self, path: &syn::ExprPath) -> Option<(DataType, String)> {
        if let Some(q) = &path.qself {
            if q.position != 0 || path.path.segments.len() != 1 {
                return None;
            }
            let Receiver::Value(data) = self.typed_receiver(&q.ty)? else {
                return None;
            };
            return Some((data, name(&path.path.segments[0].ident)));
        }
        let (data, member) = self.data_path(&path.path)?;
        Some((data, member?))
    }

    pub(super) fn check_data_call(&mut self, expr: &syn::ExprPath, args: usize) {
        let Some((data, member)) = self.data_member(expr) else {
            return;
        };
        let arity = match (data, member.as_str()) {
            (DataType::File, "try_clone") => 1,
            (DataType::Instant | DataType::SystemTime, "now") => 0,
            (DataType::Instant | DataType::SystemTime, "elapsed") => 1,
            (DataType::Ipv4, "new") => 4,
            (DataType::Ipv6, "new") => 8,
            (DataType::Ipv4 | DataType::Ipv6, _) if data.methods().contains(&member.as_str()) => 1,
            _ => return,
        };
        if let Some(last) = expr.path.segments.last()
            && (args != arity || !last.arguments.is_none())
        {
            self.reject(
                "unresolved-path",
                "unsupported arguments for this standard operation",
                last.ident.span(),
            );
        }
    }

    // A match carries its payload type only if the sole continuing arm
    // returns the binding itself. Error guards may select different early
    // returns, but a guard alone never establishes exhaustive coverage.
    fn match_success(&self, m: &syn::ExprMatch) -> Option<Receiver> {
        // success_receiver also models Option and some implicit adapters.
        // Require a direct, known Result producer here.
        let Expr::Call(call) = &*m.expr else {
            return None;
        };
        let Expr::Path(p) = &*call.func else {
            return None;
        };
        if self.shadowed_std(&p.path)
            || p.path.segments.iter().any(|s| !s.arguments.is_none())
            || (p.path.leading_colon.is_some() && p.path.segments.first()?.ident != "std")
        {
            return None;
        }
        let payload = match call.args.len() {
            0 if self.location_call(p) => Receiver::Value(DataType::FilePath),
            1 => self.file_result(&call.func)?,
            _ => return None,
        };
        // Even a lowercase identifier may name an imported constant.
        let binding = |pat: &syn::PatIdent| {
            let id = name(&pat.ident);
            pat.subpat.is_none()
                && !self.pattern_constant(&id)
                && !self.inherited(&id)
                && !self.program.aliases.contains_key(&id)
                && !self.scopes.iter().any(|s| s.imports.contains(&id))
        };
        let mut success = false;
        let mut fallback = false;
        for arm in &m.arms {
            let Pat::TupleStruct(pat) = &arm.pat else {
                return None;
            };
            if pat.qself.is_some() || pat.elems.len() != 1 || !arm.attrs.is_empty() {
                return None;
            }
            // The same prelude-variant shadow checks apply to Ok and Err.
            if self.option_variant(&pat.path, "Ok") {
                let (Pat::Ident(id), Expr::Path(value)) = (&pat.elems[0], &*arm.body) else {
                    return None;
                };
                if success
                    || arm.guard.is_some()
                    || id.by_ref.is_some()
                    || !binding(id)
                    || value.qself.is_some()
                    || value.path.get_ident() != Some(&id.ident)
                {
                    return None;
                }
                success = true;
            } else if self.option_variant(&pat.path, "Err") {
                let catch_all = match &pat.elems[0] {
                    Pat::Wild(_) | Pat::Rest(_) => true,
                    Pat::Ident(id) => binding(id),
                    _ => false,
                };
                if fallback || !catch_all || !matches!(&*arm.body, Expr::Return(_)) {
                    return None;
                }
                fallback = arm.guard.is_none();
            } else {
                return None;
            }
        }
        (success && fallback).then_some(payload)
    }

    // Infer only the success value of calls whose concrete return type is
    // known. In particular, a method named parse on arbitrary data is opaque.
    fn success_receiver(&self, expr: &Expr) -> Option<Receiver> {
        // Result::map_err changes only the residual. Follow known Result
        // producers, never Option, a custom method, or an inferred success
        // type obtained by applying an arbitrary callback.
        if let Expr::MethodCall(map) = expr
            && map.method == "map_err"
            && map.turbofish.is_none()
            && map.args.len() == 1
            && !self.trait_conflict("map_err")
        {
            return match &*map.receiver {
                Expr::MethodCall(c)
                    if c.turbofish.is_none()
                        && !self.trait_conflict(&name(&c.method))
                        && matches!(
                            (
                                self.receiver(&c.receiver),
                                name(&c.method).as_str(),
                                c.args.len()
                            ),
                            (
                                Some(Receiver::Value(DataType::SystemTime)),
                                "duration_since",
                                1
                            ) | (Some(Receiver::Value(DataType::SystemTime)), "elapsed", 0)
                                | (
                                    Some(Receiver::Value(
                                        DataType::File | DataType::FilePath | DataType::DirEntry
                                    )),
                                    "metadata",
                                    0
                                )
                                | (
                                    Some(Receiver::Value(DataType::Metadata)),
                                    "created" | "accessed" | "modified",
                                    0
                                )
                        ) =>
                {
                    self.method_result(c, true)
                }
                Expr::Call(c) if c.args.len() == 1 => self.file_result(&c.func),
                _ => None,
            };
        }
        match expr {
            Expr::MethodCall(m) => self.method_result(m, true),
            Expr::Path(_) | Expr::Paren(_)
                if self.receiver(expr) == Some(Receiver::EntryResult) =>
            {
                Some(Receiver::Value(DataType::DirEntry))
            }
            Expr::Call(call) => {
                if let Expr::Path(p) = call.func.as_ref() {
                    if call.args.is_empty() && self.location_call(p) {
                        return Some(Receiver::Value(DataType::FilePath));
                    }
                    if p.qself.is_none()
                        && let Some(record) = self.record_success(&p.path, call.args.len())
                    {
                        return Some(record);
                    }
                }
                if let Expr::Path(p) = call.func.as_ref()
                    && let Some((DataType::SystemTime, member)) = self.data_member(p)
                    && matches!(member.as_str(), "elapsed" | "duration_since")
                {
                    return Some(Receiver::Value(DataType::Duration));
                }
                if call.args.len() != 1 {
                    return None;
                }
                self.file_result(&call.func)
            }
            _ => None,
        }
    }

    pub(super) fn filesystem_callback(&self, call: &syn::ExprMethodCall) -> Option<Receiver> {
        if call.turbofish.is_some() {
            return None;
        }
        match name(&call.method).as_str() {
            "and_then"
                if !self.trait_conflict("and_then")
                    && matches!(&*call.receiver,Expr::Call(c) if c.args.len()==1 && self.file_result(&c.func)==Some(Receiver::Value(DataType::Metadata))) =>
            {
                Some(Receiver::Value(DataType::Metadata))
            }
            // The outer Result has been handled. Each yielded entry is
            // still fallible until the closure handles its own Result.
            "map"
                if !self.trait_conflict("map")
                    && self.receiver(&call.receiver) == Some(Receiver::Directory) =>
            {
                Some(Receiver::EntryResult)
            }
            _ => None,
        }
    }

    // Identify the success type of a fallible free function or constructor.
    fn file_result(&self, function: &Expr) -> Option<Receiver> {
        let Expr::Path(p) = function else { return None };
        if p.qself.is_some() {
            return None;
        }
        let segments: Vec<_> = p.path.segments.iter().map(|s| name(&s.ident)).collect();
        if let [id] = segments.as_slice()
            && self
                .scopes
                .iter()
                .any(|s| s.values.contains(id) || s.items.has_value(id))
        {
            return None;
        }
        let path = self.expand_alias(&segments, self.scopes.len())?;
        let [root, module, item, rest @ ..] = path.as_slice() else {
            return None;
        };
        if root != "std" || module != "fs" {
            return None;
        }
        match (item.as_str(), rest) {
            ("canonicalize", [])
                if !self.shadowed_std(&p.path)
                    && p.path.segments.iter().all(|s| s.arguments.is_none()) =>
            {
                Some(Receiver::Value(DataType::FilePath))
            }
            ("read_dir", [])
                if !self.shadowed_std(&p.path)
                    && p.path.segments.iter().all(|s| s.arguments.is_none()) =>
            {
                Some(Receiver::Directory)
            }
            ("metadata" | "symlink_metadata", [])
                if !self.shadowed_std(&p.path)
                    && p.path.segments.iter().all(|s| s.arguments.is_none()) =>
            {
                Some(Receiver::Value(DataType::Metadata))
            }
            ("File", [member]) if matches!(member.as_str(), "open" | "create" | "create_new") => {
                Some(Receiver::Value(DataType::File))
            }
            _ => None,
        }
    }

    fn method_result(&self, call: &syn::ExprMethodCall, tried: bool) -> Option<Receiver> {
        use DataType::{
            DirEntry, Duration, File, FilePath, FileType, Instant, Metadata, OpenOptions,
            Permissions, SystemTime, SystemTimeError,
        };
        if matches!(
            (name(&call.method).as_str(), tried, call.args.len()),
            ("ok", true, 0) | ("unwrap", false, 0) | ("expect", false, 1)
        ) && call.turbofish.is_none()
            && !self.trait_conflict(&name(&call.method))
        {
            return self.success_receiver(&call.receiver).filter(|r| {
                matches!(
                    r,
                    Receiver::JoinHandle
                        | Receiver::Directory
                        | Receiver::Value(
                            Instant
                                | SystemTime
                                | Duration
                                | Metadata
                                | DirEntry
                                | DataType::Ipv4
                                | DataType::Ipv6
                        )
                )
            });
        }
        let receiver = self.receiver(&call.receiver)?;
        if call.turbofish.is_none() && !self.trait_conflict(&name(&call.method)) {
            match (
                receiver,
                name(&call.method).as_str(),
                tried,
                call.args.len(),
            ) {
                (Receiver::ThreadBuilder, "name" | "stack_size", false, 1) => {
                    return Some(receiver);
                }
                (Receiver::ThreadBuilder, "spawn", true, 1)
                | (Receiver::ThreadScope, "spawn", false, 1) => return Some(Receiver::JoinHandle),
                (Receiver::ThreadBuilder, "spawn_scoped", true, 2)
                    if self.receiver(&call.args[0]) == Some(Receiver::ThreadScope) =>
                {
                    return Some(Receiver::JoinHandle);
                }
                (Receiver::JoinHandle, "thread", false, 0)
                | (Receiver::Thread, "clone", false, 0) => return Some(Receiver::Thread),
                _ => {}
            }
        }
        if tried
            && receiver == Receiver::Text
            && call.method == "parse"
            && call.args.is_empty()
            && !self.trait_conflict("parse")
        {
            let args = &call.turbofish.as_ref()?.args;
            if args.len() == 1
                && let GenericArgument::Type(ty) = args.first()?
            {
                return self
                    .typed_receiver(ty)
                    .filter(|r| matches!(r, Receiver::Value(DataType::Ipv4 | DataType::Ipv6)));
            }
        }
        if matches!(
            receiver,
            Receiver::Channel(super::channel::End::Send | super::channel::End::Bounded)
        ) && !tried
            && call.method == "clone"
            && call.args.is_empty()
            && call.turbofish.is_none()
            && !self.trait_conflict("clone")
        {
            return Some(receiver);
        }
        if let Receiver::Shared(kind) = receiver
            && !tried
        {
            match name(&call.method).as_str() {
                "clone" => return Some(receiver),
                "as_ref" => return Some(Receiver::Value(DataType::Sync(kind))),
                "wait" if kind == Kind::Barrier => {
                    return Some(Receiver::Value(DataType::Sync(Kind::BarrierWaitResult)));
                }
                _ => {}
            }
        }
        let Receiver::Value(source) = receiver else {
            return None;
        };
        match (source, name(&call.method).as_str(), tried) {
            (File, "try_clone", true)
                if call.args.is_empty()
                    && call.turbofish.is_none()
                    && !self.trait_conflict("try_clone") =>
            {
                Some(Receiver::Value(File))
            }
            (FilePath, "symlink_metadata", true)
            | (File | DirEntry | FilePath, "metadata", true)
                if call.args.is_empty()
                    && call.turbofish.is_none()
                    && !self.trait_conflict(&name(&call.method)) =>
            {
                Some(Receiver::Value(Metadata))
            }
            (FilePath, "read_dir", true)
                if call.args.is_empty()
                    && call.turbofish.is_none()
                    && !self.trait_conflict("read_dir") =>
            {
                Some(Receiver::Directory)
            }
            (FilePath, "read_link" | "canonicalize", true)
            | (FilePath, "as_path" | "join" | "to_path_buf", false)
            | (DirEntry, "path", false)
                if call.args.len() == usize::from(call.method == "join")
                    && call.turbofish.is_none()
                    && !self.trait_conflict(&name(&call.method)) =>
            {
                Some(Receiver::Value(FilePath))
            }
            (OpenOptions, "open", true) => Some(Receiver::Value(File)),
            (OpenOptions, member, false)
                if member != "open" && source.methods().contains(&member) =>
            {
                Some(Receiver::Value(OpenOptions))
            }
            (Metadata, "created" | "accessed" | "modified", true) => {
                Some(Receiver::Value(SystemTime))
            }
            (DataType::Sync(Kind::Barrier), "wait", false) => {
                Some(Receiver::Value(DataType::Sync(Kind::BarrierWaitResult)))
            }
            (DirEntry, "file_type", true) | (Metadata, "file_type", false) => {
                Some(Receiver::Value(FileType))
            }
            (Metadata, "permissions", false)
                if call.args.is_empty()
                    && call.turbofish.is_none()
                    && !self.trait_conflict("permissions") =>
            {
                Some(Receiver::Value(Permissions))
            }
            (Instant, "elapsed" | "duration_since" | "saturating_duration_since", false)
            | (Instant, "checked_duration_since", true)
            | (SystemTime, "elapsed" | "duration_since", true)
            | (SystemTimeError, "duration", false)
            | (
                Duration,
                "saturating_add" | "saturating_sub" | "saturating_mul" | "abs_diff",
                false,
            )
            | (Duration, "checked_mul" | "checked_div", true) => Some(Receiver::Value(Duration)),
            (Instant | SystemTime | Duration, "checked_add" | "checked_sub", true) => {
                Some(Receiver::Value(source))
            }
            _ => None,
        }
    }
}
