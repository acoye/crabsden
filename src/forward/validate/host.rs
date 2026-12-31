//! Match the complete standard path after resolving aliases. Sharing this
//! classification keeps the effect review aligned with path admission.
use super::{Receiver, Span, Validator, name};
use syn::{Expr, Pat, spanned::Spanned, visit::Visit};

pub(super) enum Api {
    Environment,
    TextIterator,
    TempDir,
    Location,
    SplitPaths,
    JoinPaths,
    ProcessId,
    MonotonicClock,
    WallClock,
    Exit,
    Status,
    Sleep,
    Yield,
    Parallelism,
    Builder,
    BuilderNew,
    Current,
    ThreadObject,
    Spawn,
    Scope,
}

pub(super) fn classify(path: &[String]) -> Option<Api> {
    let [root, module, item, suffix @ ..] = path else {
        return None;
    };
    if root != "std" {
        return None;
    }
    Some(match (module.as_str(), item.as_str(), suffix) {
        ("env", "args" | "Args" | "vars" | "Vars", []) => Api::TextIterator,
        (
            "env",
            "args_os" | "ArgsOs" | "vars_os" | "VarsOs" | "var" | "var_os" | "VarError",
            [],
        ) => Api::Environment,
        ("env", "VarError", [variant])
            if matches!(variant.as_str(), "NotPresent" | "NotUnicode") =>
        {
            Api::Environment
        }
        ("env", "temp_dir", []) => Api::TempDir,
        ("env", "current_dir" | "current_exe", []) => Api::Location,
        ("env", "split_paths" | "SplitPaths" | "JoinPathsError", []) => Api::SplitPaths,
        ("env", "join_paths", []) => Api::JoinPaths,
        ("process", "id", []) => Api::ProcessId,
        ("process", "exit", []) => Api::Exit,
        ("process", "ExitCode", []) => Api::Status,
        ("thread", "sleep", []) => Api::Sleep,
        ("thread", "yield_now", []) => Api::Yield,
        ("thread", "available_parallelism", []) => Api::Parallelism,
        ("thread", "Builder", []) => Api::Builder,
        ("thread", "Builder", [method]) if method == "new" => Api::BuilderNew,
        ("thread", "current", []) => Api::Current,
        ("thread", "Scope" | "JoinHandle" | "ScopedJoinHandle" | "Thread" | "ThreadId", []) => {
            Api::ThreadObject
        }
        ("thread", "spawn", []) => Api::Spawn,
        ("thread", "scope", []) => Api::Scope,
        ("process", "ExitCode", [member])
            if matches!(member.as_str(), "SUCCESS" | "FAILURE" | "from" | "default") =>
        {
            Api::Status
        }
        _ => return None,
    })
}

impl Validator<'_, '_> {
    // Keep constructor inference and call validation on the same alias path.
    // A type, value or import in an inner block can shadow a standard name.
    fn call_path(&self, p: &syn::ExprPath) -> Option<Vec<String>> {
        let parts: Vec<_> = p.path.segments.iter().map(|s| name(&s.ident)).collect();
        if p.qself.is_some()
            || self.shadowed_std(&p.path)
            || matches!(parts.as_slice(), [id] if self.scopes.iter().any(|s|
                s.values.contains(id) || s.items.has_value(id)))
        {
            return None;
        }
        self.expand_alias(&parts, self.scopes.len())
    }

    pub(super) fn location_call(&self, p: &syn::ExprPath) -> bool {
        p.path.segments.iter().all(|s| s.arguments.is_none())
            && matches!(
                self.call_path(p).as_deref().and_then(classify),
                Some(Api::Location)
            )
    }

    pub(super) fn temp_dir_call(&self, p: &syn::ExprPath) -> bool {
        p.path.segments.iter().all(|s| s.arguments.is_none())
            && matches!(
                self.call_path(p).as_deref().and_then(classify),
                Some(Api::TempDir)
            )
    }

    pub(super) fn thread_constructor(&self, p: &syn::ExprPath, args: usize) -> Option<Receiver> {
        if p.path.segments.iter().any(|s| !s.arguments.is_none()) {
            return None;
        }
        match (classify(&self.call_path(p)?)?, args) {
            (Api::BuilderNew, 0) => Some(Receiver::ThreadBuilder),
            (Api::Spawn, 1) => Some(Receiver::JoinHandle),
            (Api::Current, 0) => Some(Receiver::Thread),
            _ => None,
        }
    }

    // A closure parameter has the type &Scope only when the callee resolves
    // to the standard function. In particular a local value may shadow an
    // imported function even if its spelling and signature look the same.
    pub(super) fn thread_call(&mut self, call: &syn::ExprCall, p: &syn::ExprPath) -> bool {
        let Some(expanded) = self.call_path(p) else {
            return false;
        };
        if super::channel::path(&expanded)
            && matches!(
                expanded.last().map(String::as_str),
                Some("channel" | "sync_channel")
            )
            && self.channel_pair(p, call.args.len()).is_none()
        {
            self.reject(
                "unresolved-path",
                "unexpected channel constructor arguments",
                call.span(),
            );
        }
        let (arity, scope) = match classify(&expanded) {
            Some(Api::Scope) => (1, true),
            Some(Api::Spawn | Api::Sleep) => (1, false),
            Some(Api::Yield | Api::Parallelism | Api::BuilderNew | Api::Current) => (0, false),
            Some(Api::Builder | Api::ThreadObject) => {
                self.reject(
                    "unresolved-path",
                    "a thread type is not a constructor",
                    call.span(),
                );
                return false;
            }
            _ => return false,
        };
        if call.args.len() != arity || p.path.segments.iter().any(|s| !s.arguments.is_none()) {
            self.reject(
                "unresolved-path",
                "unexpected standard thread call arguments",
                call.span(),
            );
            return false;
        }
        if scope && let Some(Expr::Closure(callback)) = call.args.first() {
            if callback.inputs.len() != 1 {
                self.reject(
                    "unsupported-closure",
                    "a thread scope callback takes one argument",
                    callback.span(),
                );
            } else if matches!(callback.inputs.first(), Some(Pat::Ident(b)) if b.subpat.is_none()) {
                for attr in &call.attrs {
                    self.visit_attribute(attr);
                }
                self.visit_expr(&call.func);
                self.closure(callback, Some(Receiver::ThreadScope));
                return true;
            }
        }
        false
    }

    pub(super) fn thread_method(&mut self, call: &syn::ExprMethodCall, method: &str) -> bool {
        use Receiver::{JoinHandle, Thread, ThreadBuilder, ThreadScope};
        if !matches!(
            method,
            "spawn"
                | "spawn_scoped"
                | "name"
                | "stack_size"
                | "thread"
                | "join"
                | "is_finished"
                | "id"
                | "unpark"
        ) {
            return false;
        }
        let (arity, effect) = match (self.receiver(&call.receiver), method) {
            (Some(ThreadScope), "spawn") => (1, Api::Spawn),
            (Some(ThreadBuilder), "name" | "stack_size") => (1, Api::Builder),
            (Some(ThreadBuilder), "spawn") => (1, Api::Spawn),
            (Some(ThreadBuilder), "spawn_scoped") => (2, Api::Spawn),
            (Some(JoinHandle), "thread" | "join" | "is_finished") => (0, Api::ThreadObject),
            (Some(Thread), "name" | "id" | "unpark") => (0, Api::ThreadObject),
            _ => return false,
        };
        if call.args.len() != arity
            || call.turbofish.is_some()
            || self.trait_conflict(method)
            || (method == "spawn_scoped" && self.receiver(&call.args[0]) != Some(ThreadScope))
        {
            self.reject(
                "ambiguous-method",
                "expected a resolved thread method with matching arguments and scope",
                call.span(),
            );
        }
        self.review_host(effect, call.span());
        true
    }

    pub(super) fn review_host(&mut self, api: Api, span: Span) {
        let (partial, review) = match api {
            Api::Environment => (
                false,
                "Review argument bytes, variable names and Unicode handling. Rattle reads immutable startup data and uses the first matching environment entry. Do not expose sensitive values.",
            ),
            Api::TextIterator => (
                true,
                "Rattle reads immutable startup data. Iterating text arguments or environment entries can panic on invalid UTF-8. Review encoding and exposure of sensitive values.",
            ),
            Api::TempDir => (
                false,
                "Rattle uses the startup TMPDIR value or /tmp. Treat this path as untrusted and potentially shared. Check permissions, links and exclusive creation before use.",
            ),
            Api::Location => (
                true,
                "Review partial, unconfined path lookup, working directory changes and Linux /proc/self/exe availability. Do not trust a returned path as an executable identity.",
            ),
            Api::SplitPaths => (
                false,
                "Review Linux path list semantics, including colon separators and empty components.",
            ),
            Api::JoinPaths => (
                true,
                "Rattle join_paths is partial. Check iterator termination and errors for paths containing a colon.",
            ),
            Api::ProcessId => (
                true,
                "Review partial, unconfined process ID lookup. Linux process IDs can be reused and do not guarantee unique file names.",
            ),
            Api::MonotonicClock => (
                true,
                "Review partial, unconfined monotonic clock reads. Rattle can panic if Linux refuses the clock request. Instant differences saturate at zero.",
            ),
            Api::WallClock => (
                true,
                "Review partial, unconfined wall clock reads. Rattle can panic if Linux refuses the clock request. Handle backward adjustments and errors for future timestamps.",
            ),
            Api::Exit => (
                true,
                "Rattle exit is partial and unconfined. It flushes standard output, terminates all threads and skips destructors. Review cleanup and buffered writes. Linux retains only the low eight status bits.",
            ),
            Api::Status => (
                false,
                "Review exit status conventions. Rattle uses a byte with success 0 and failure 1.",
            ),
            Api::Sleep => (
                true,
                "Review partial, unconfined thread sleep, timer granularity and scheduling delays.",
            ),
            Api::Yield => (
                true,
                "Review thread scheduling. Yielding does not guarantee progress or fairness.",
            ),
            Api::Parallelism => (
                true,
                "Handle thread parallelism query failures. Rattle uses Linux CPU affinity and can overestimate a container quota.",
            ),
            Api::Builder | Api::BuilderNew => (
                true,
                "Review thread stack sizes, allocation failures and naming. Rattle raises small nonzero stack sizes and retains names in the Rust-dialect handle. Check NUL bytes and operating system naming separately.",
            ),
            Api::Current | Api::ThreadObject => (
                true,
                "Review thread identity and names, thread-local destruction, wake tokens and join progress. Dropping an ordinary handle detaches the worker. A finished closure can still have destructors pending. Rattle panics abort instead of returning a join error.",
            ),
            Api::Scope | Api::Spawn => (
                true,
                "Review thread creation, Send and Unconditional captures, borrowing, resource exhaustion and join progress. Scoped threads must finish before scope exit. Rattle panics abort the process, so join cannot recover a panic payload.",
            ),
        };
        if self.total && partial {
            self.reject(
                "totality-io",
                "this host operation can panic, fail to terminate or require unconfined I/O",
                span,
            );
        }
        self.checked.obligations.insert(review.into());
    }
}
