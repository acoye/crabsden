//! The Rust dialect exposes fallible locks, unlike native Rattle. Restrict
//! selection to members present in both Rust and the pinned dialect.
use super::{DataType, Receiver, Validator, name};
use proc_macro2::Span;
use syn::{Expr, GenericArgument, Item, Member, PathArguments, Type};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Mutex,
    RwLock,
    Barrier,
    BarrierWaitResult,
    Condvar,
    WaitTimeoutResult,
    Once,
    OnceLock,
    PoisonError,
    TryLockError,
    // These are supported names, but do not grant any additional methods.
    Guard,
    Result,
}

impl Kind {
    pub(super) fn from_name(id: &str) -> Option<Self> {
        Some(match id {
            "Mutex" => Self::Mutex,
            "RwLock" => Self::RwLock,
            "Barrier" => Self::Barrier,
            "BarrierWaitResult" => Self::BarrierWaitResult,
            "Condvar" => Self::Condvar,
            "WaitTimeoutResult" => Self::WaitTimeoutResult,
            "Once" => Self::Once,
            "OnceLock" => Self::OnceLock,
            "PoisonError" => Self::PoisonError,
            "TryLockError" => Self::TryLockError,
            "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard" => Self::Guard,
            "LockResult" | "TryLockResult" => Self::Result,
            _ => return None,
        })
    }

    pub(super) fn associated(self, member: &str) -> bool {
        match self {
            Self::Mutex | Self::RwLock => matches!(member, "new" | "default" | "from"),
            Self::Condvar | Self::OnceLock => matches!(member, "new" | "default"),
            Self::Barrier | Self::Once | Self::PoisonError => member == "new",
            Self::TryLockError => matches!(member, "WouldBlock" | "Poisoned"),
            _ => false,
        }
    }

    pub(super) fn methods(self) -> &'static [&'static str] {
        match self {
            Self::Mutex => &[
                "lock",
                "try_lock",
                "into_inner",
                "get_mut",
                "is_poisoned",
                "clear_poison",
            ],
            Self::RwLock => &[
                "read",
                "write",
                "try_read",
                "try_write",
                "into_inner",
                "get_mut",
                "is_poisoned",
                "clear_poison",
            ],
            Self::Barrier => &["wait"],
            Self::BarrierWaitResult => &["is_leader"],
            Self::Condvar => &[
                "wait",
                "wait_while",
                "wait_timeout",
                "wait_timeout_while",
                "notify_one",
                "notify_all",
            ],
            Self::WaitTimeoutResult => &["timed_out"],
            Self::Once => &["call_once", "is_completed"],
            Self::OnceLock => &[
                "get",
                "get_mut",
                "get_or_init",
                "set",
                "take",
                "into_inner",
                "wait",
            ],
            Self::PoisonError => &["into_inner", "get_ref", "get_mut"],
            Self::TryLockError | Self::Result | Self::Guard => &[],
        }
    }
}

impl Validator<'_, '_> {
    pub(super) fn review_sync(&mut self, kind: Kind, span: Span) {
        if self.total {
            self.reject(
                "totality-sync",
                "synchronization requires the Rust dialect and can block or dispatch partial code",
                span,
            );
        }
        self.checked.obligations.insert(
            "Review synchronization for blocking, deadlock, fairness and guard lifetimes. Rattle aborts on panic, so locks never become poisoned. Check any Rust recovery or poisoning logic separately.".into()
        );
        match kind {
            Kind::Condvar | Kind::WaitTimeoutResult => {
                self.checked.obligations.insert("Check the mutex paired with each condition variable, spurious wakeups and predicate loops. Timed waits require unconfined clock access and may race with notifications.".into());
            }
            Kind::Barrier | Kind::BarrierWaitResult => {
                self.checked.obligations.insert("Check the barrier participant count and progress in each round. Do not rely on which participant becomes leader.".into());
            }
            Kind::Once | Kind::OnceLock => {
                self.checked.obligations.insert(
                    "Review initializer reentrancy, progress and effects if initialization panics."
                        .into(),
                );
            }
            _ => {}
        }
    }

    // Only a known receiver supplies a synchronization method. In particular
    // read and write are not ambient permissions to call an I/O method.
    pub(super) fn sync_method(&mut self, call: &syn::ExprMethodCall, method: &str) -> bool {
        let kind = match self.receiver(&call.receiver) {
            Some(Receiver::Shared(_)) if matches!(method, "clone" | "as_ref") => return true,
            Some(Receiver::Shared(k) | Receiver::Value(DataType::Sync(k))) => k,
            _ => return false,
        };
        if kind.methods().is_empty() {
            return false;
        }
        self.review_sync(kind, call.method.span());
        if !kind.methods().contains(&method) {
            self.reject(
                "unresolved-method",
                "unsupported method for this synchronization primitive",
                call.method.span(),
            );
        }
        true
    }

    // Resolve record fields in their declaration scope. Never infer a field
    // type from an unrelated struct with the same field name.
    pub(super) fn field_receiver(&self, base: &Expr, field: &Member) -> Option<Receiver> {
        let Receiver::Record(index) = self.receiver(base)? else {
            return None;
        };
        let Item::Struct(record) = &self.program.file.items[index] else {
            return None;
        };
        let field = match field {
            Member::Named(id) => record
                .fields
                .iter()
                .find(|f| f.ident.as_ref() == Some(id))?,
            Member::Unnamed(index) => record.fields.iter().nth(index.index as usize)?,
        };
        self.declared_receiver(&field.ty, 0, Some(&record.generics), 0)
    }

    // A small bounded walk covers records, concrete aliases, builtins and
    // Arc<T>. Do not infer the contents of an arbitrary Deref implementation.
    pub(super) fn declared_receiver(
        &self,
        ty: &Type,
        depth: usize,
        params: Option<&syn::Generics>,
        steps: usize,
    ) -> Option<Receiver> {
        if steps > 24 {
            return None;
        }
        if let Type::Slice(syn::TypeSlice { elem, .. }) | Type::Array(syn::TypeArray { elem, .. }) =
            ty
        {
            return Some(
                if self.declared_receiver(elem, depth, params, steps + 1)
                    == Some(Receiver::Unsigned)
                {
                    Receiver::UnsignedSlice
                } else {
                    Receiver::Slice
                },
            );
        }
        let Type::Path(p) = ty else {
            let inner = match ty {
                Type::Reference(r) => &r.elem,
                Type::Paren(p) => &p.elem,
                _ => return None,
            };
            return self.declared_receiver(inner, depth, params, steps + 1);
        };
        let path = super::data::type_path(ty)?;
        let head = path.first()?;
        // Self refers to the current impl, including in an associated
        // function with no self argument. A nested item cannot capture it.
        if p.path.is_ident("Self") && depth > 0 {
            let scope = self.scopes[..depth]
                .iter()
                .rev()
                .find(|s| s.item_boundary || s.types.contains("Self"))?;
            return scope.receivers.get("self").copied();
        }
        let container = matches!(
            &p.path.segments.last()?.arguments,
            PathArguments::AngleBracketed(args) if args.args.len() == 1
                && matches!(args.args.first(), Some(GenericArgument::Type(_)))
        );
        // A declared vector carries an element type even if its initializer
        // has no elements. Resolve aliases and lexical shadowing at the
        // declaration, before the name can be rebound inside a callback.
        let vector = || {
            let PathArguments::AngleBracketed(args) = &p.path.segments.last()?.arguments else {
                return None;
            };
            let GenericArgument::Type(inner) = args.args.first()? else {
                return None;
            };
            let element = match self.declared_receiver(inner, depth, params, steps + 1) {
                Some(Receiver::Value(
                    data @ (DataType::Instant | DataType::SystemTime | DataType::Duration),
                )) => Some(data),
                _ => None,
            };
            Some(Receiver::Vector(element))
        };
        if p.path.leading_colon.is_none()
            && params.is_some_and(|g| g.type_params().any(|t| name(&t.ident) == *head))
        {
            return None;
        }
        let binding = match path.as_slice() {
            [id] if !self.scopes[..depth].iter().any(|s| {
                s.types.contains(id) || s.items.types.contains(id) || s.imports.contains(id)
            }) =>
            {
                Some(id)
            }
            [root, id] if matches!(root.as_str(), "self" | "crate") => Some(id),
            _ => None,
        };
        if p.path.leading_colon.is_none()
            && let Some(id) = binding
            && let Some(&[index]) = self.program.bindings.get(id).map(Vec::as_slice)
        {
            match &self.program.file.items[index] {
                Item::Struct(_) => return Some(Receiver::Record(index)),
                Item::Type(t) => {
                    // Alias arguments do not necessarily occur in the same
                    // order as the arguments to the underlying constructor.
                    return self.declared_receiver(&t.ty, 0, Some(&t.generics), steps + 1);
                }
                _ => {}
            }
        }
        if p.path.leading_colon.is_none()
            && path.len() == 1
            && binding.is_some()
            && !self.program.bindings.contains_key(head)
            && !self.inherited(head)
        {
            if head == "Vec" && container {
                return vector();
            }
            if let Some(receiver) = Receiver::prelude(head) {
                return Some(receiver);
            }
        }
        if p.path.leading_colon.is_none()
            && matches!(head.as_str(), "core" | "std")
            && (self.program.bindings.contains_key(head)
                || self.scopes[..depth].iter().any(|s| {
                    s.types.contains(head)
                        || s.items.types.contains(head)
                        || s.imports.contains(head)
                }))
        {
            return None;
        }
        let expanded = self.expand_alias(&path, depth)?;
        if container && let Some(end) = super::channel::endpoint(&expanded) {
            return Some(end);
        }
        if let [root, module, item] = expanded.as_slice() {
            if matches!(root.as_str(), "core" | "std") {
                match (module.as_str(), item.as_str()) {
                    ("thread", "Builder" | "Thread")
                        if root == "std"
                            && p.path.segments.iter().all(|s| s.arguments.is_none()) =>
                    {
                        return Some(if item == "Builder" {
                            Receiver::ThreadBuilder
                        } else {
                            Receiver::Thread
                        });
                    }
                    // A borrowed scope can also reach spawn_scoped through
                    // a record field, outside the original scope callback.
                    ("thread", "Scope")
                        if root == "std"
                            && p.path
                                .segments
                                .iter()
                                .rev()
                                .skip(1)
                                .all(|s| s.arguments.is_none())
                            && matches!(&p.path.segments.last()?.arguments,
                            PathArguments::AngleBracketed(args) if args.args.len() == 2 &&
                            args.args.iter().all(|arg| matches!(arg, GenericArgument::Lifetime(_)))) =>
                    {
                        return Some(Receiver::ThreadScope);
                    }
                    ("thread", "JoinHandle") if root == "std" && container => {
                        return Some(Receiver::JoinHandle);
                    }
                    ("thread", "ScopedJoinHandle")
                        if root == "std"
                            && matches!(&p.path.segments.last()?.arguments,
                            PathArguments::AngleBracketed(args) if args.args.len() == 2 &&
                            matches!(args.args[0], GenericArgument::Lifetime(_)) &&
                            matches!(args.args[1], GenericArgument::Type(_))) =>
                    {
                        return Some(Receiver::JoinHandle);
                    }
                    ("option", "Option") => return Some(Receiver::Option),
                    ("primitive", n) if n != "Option" => return Receiver::prelude(n),
                    ("fmt", "Formatter") if root == "std" => return Some(Receiver::Formatter),
                    ("path", "Path" | "PathBuf")
                        if root == "std"
                            && p.path.segments.iter().all(|s| s.arguments.is_none()) =>
                    {
                        return Some(Receiver::Value(DataType::FilePath));
                    }
                    ("collections", "VecDeque") if root == "std" && container => {
                        return Some(Receiver::Deque);
                    }
                    ("collections", "BTreeMap")
                        if root == "std"
                            && matches!(&p.path.segments.last()?.arguments,
                            PathArguments::AngleBracketed(args) if args.args.len()==2
                            && args.args.iter().all(|a|matches!(a, GenericArgument::Type(_)))) =>
                    {
                        return Some(Receiver::OrderedMap);
                    }
                    ("vec", "Vec") if root == "std" && container => return vector(),
                    _ => {}
                }
            }
        } else {
            return None;
        }
        match DataType::from_path(&expanded)? {
            data @ (DataType::Sync(_)
            | DataType::StandardInput
            | DataType::StandardOutput
            | DataType::Instant
            | DataType::SystemTime
            | DataType::Duration
            | DataType::SystemTimeError
            | DataType::Ipv4
            | DataType::Ipv6) => Some(Receiver::Value(data)),
            DataType::Arc => {
                if self.scopes[..depth]
                    .iter()
                    .any(|s| s.items.types.contains(head))
                {
                    return None;
                }
                let PathArguments::AngleBracketed(args) = &p.path.segments.last()?.arguments else {
                    return None;
                };
                let GenericArgument::Type(inner) = args.args.first()? else {
                    return None;
                };
                self.declared_receiver(inner, depth, params, steps + 1)?
                    .shared()
            }
            _ => None,
        }
    }
}

impl Receiver {
    pub(super) fn shared(self) -> Option<Self> {
        match self {
            Self::Value(DataType::Sync(kind)) => Some(Self::Shared(kind)),
            Self::Record(_) | Self::Shared(_) => Some(self),
            _ => None,
        }
    }
}
