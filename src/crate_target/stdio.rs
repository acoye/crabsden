//! Adapt standard Unix streams and owned file operations. Raw descriptors
//! must be known standard streams, even through private forwarding helpers.
use crate::{
    Diagnostic, Result,
    forward::{self, name},
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::{
    Expr, Item, Lit, Stmt, Type, UseTree,
    visit::{self, Visit},
};

mod closed;
mod files;

// One error type for the entire translated crate, including submodules.
// The duplicate refers to the same open file description, without taking
// ownership of or buffering the original standard descriptor.
const PREFIX: &str = r#"
#[allow(dead_code)]
mod __rr_stdio {
    use ::std::fs::File;
    use ::std::os::fd::{AsFd, AsRawFd};
    use ::std::io::{Read, Write};

"#;

// Each session is a non-Copy, zero-size handle. Ending it consumes the
// handle and leaves the process descriptor open. The logged wrappers add
// standard Read/Write, without promising an effect log at runtime.
const SESSIONS: &str = r#"
        pub struct StdinSession {}
        pub struct StdoutSession {}
        pub fn stdin_session() -> StdinSession { StdinSession {} }
        pub fn stdout_session() -> StdoutSession { StdoutSession {} }
        impl StdinSession {
            pub fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
                super::read(::std::io::stdin, 0, buf).map_err(Error::from)
            }
            pub fn end(self) {}
        }
        impl StdoutSession {
            pub fn write(&mut self, buf: &[u8]) -> Result<usize> {
                super::write((::std::io::stdout, ::std::io::stderr), 1, buf).map_err(Error::from)
            }
            pub fn end(self) {}
        }
        pub mod logged {
            use super::{Result, StdinSession, StdoutSession};
            pub struct Scanner(StdinSession);
            pub struct Printer(StdoutSession);
            impl Scanner {
                pub fn new(input: StdinSession) -> Self { Self(input) }
                pub fn into_inner(self) -> StdinSession { self.0 }
            }
            impl ::std::io::Read for Scanner {
                fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
                    if buf.is_empty() { return Ok(0); }
                    self.0.read(buf)
                }
            }
            impl Printer {
                pub fn new(output: StdoutSession) -> Self { Self(output) }
                pub fn into_inner(self) -> StdoutSession { self.0 }
            }
            impl ::std::io::Write for Printer {
                fn write(&mut self, buf: &[u8]) -> Result<usize> {
                    if buf.is_empty() { return Ok(0); }
                    self.0.write(buf)
                }
                fn flush(&mut self) -> Result<()> { Ok(()) }
            }
"#;

const SUPPORT: &str = r#"
        pub(super) use ::std::io::{Error, IoSlice, IoSliceMut, Result, Stderr, Stdin, Stdout};
        #[derive(Clone, Copy, Debug)]
        pub struct Errno(pub u16);

        impl From<Errno> for Error {
            fn from(error: Errno) -> Self {
                Self::from_raw_os_error(i32::from(error.0))
            }
        }
    }

    fn errno(error: io::Error) -> io::Errno {
        // Preserve host errno. Errors without a representable OS number
        // fall back to EIO on Linux and macOS.
        io::Errno(error.raw_os_error().and_then(|n| u16::try_from(n).ok())
            .filter(|n| *n != 0).unwrap_or(5))
    }

    fn duplicate(stream: impl AsFd, descriptor: u32) -> io::Result<File> {
        let handle = stream.as_fd();
        if handle.as_raw_fd() as u32 != descriptor {
            return Err(io::Error::from_raw_os_error(9));
        }
        // Unlike a direct system call, duplication can fail if the process
        // has reached its open-file limit.
        handle.try_clone_to_owned().map(File::from)
    }

    pub fn read(open: fn() -> io::Stdin, fd: u32, buf: &mut [u8]) -> Result<usize, io::Errno> {
        duplicate(open(), fd).and_then(|mut f| f.read(buf)).map_err(errno)
    }

    type Outputs = (fn() -> io::Stdout, fn() -> io::Stderr);

    fn output((out, err): Outputs, fd: u32) -> io::Result<File> {
        match fd {
            1 => duplicate(out(), fd),
            2 => duplicate(err(), fd),
            _ => Err(io::Error::from_raw_os_error(9)),
        }
    }

    pub fn write(open: Outputs, fd: u32, buf: &[u8]) -> Result<usize, io::Errno> {
        output(open, fd).and_then(|mut f| f.write(buf)).map_err(errno)
    }

    pub fn write_all(open: Outputs, fd: u32, buf: &[u8]) -> io::Result<()> {
        if buf.is_empty() { return Ok(()); }
        output(open, fd)?.write_all(buf)
    }

    pub fn read_vectored(open: fn() -> io::Stdin, fd: u32, buf: &mut [io::IoSliceMut<'_>])
        -> Result<usize, io::Errno>
    {
        let count = buf.len().min(1024);
        duplicate(open(), fd).and_then(|mut f| f.read_vectored(&mut buf[..count])).map_err(errno)
    }

    pub fn write_vectored(open: Outputs, fd: u32, buf: &[io::IoSlice<'_>])
        -> Result<usize, io::Errno>
    {
        let count = buf.len().min(1024);
        output(open, fd).and_then(|mut f| f.write_vectored(&buf[..count])).map_err(errno)
    }
}
"#;

#[derive(Default, Clone, Copy)]
pub(super) struct Support {
    pub(super) sessions: bool,
    pub(super) files: bool,
    pub(super) file_paths: bool,
    pub(super) unix_close: bool,
}

impl Support {
    fn include(&mut self, other: Self) {
        self.sessions |= other.sessions;
        self.files |= other.files;
        self.file_paths |= other.file_paths;
        self.unix_close |= other.unix_close;
    }
}

pub(super) fn install(root: &mut String, support: Support) -> Result<()> {
    let file = forward::parse(root)?;
    if file
        .items
        .iter()
        .flat_map(forward::defined_names)
        .any(|s| s == "__rr_stdio")
    {
        return Err(Diagnostic::new(
            "stdio",
            "the standard stream support module name is already in use",
        ));
    }
    root.push_str(PREFIX);
    files::install(root, support);
    root.push_str("    pub mod io {");
    if support.sessions {
        root.push_str(SESSIONS);
        if support.files {
            root.push_str(include_str!("stdio/logged.rs"));
        }
        root.push_str("        }");
    }
    root.push_str(SUPPORT);
    Ok(())
}

fn number(expr: &Expr) -> Option<u32> {
    if let Expr::Lit(literal) = expr
        && let Lit::Int(n) = &literal.lit
        && matches!(n.suffix(), "" | "u32")
    {
        return n.base10_parse().ok();
    }
    None
}

// Be conservative when block items, generic parameters or patterns can change
// the meaning of a path. Never try to expand a macro to discover a binding.
#[derive(Default)]
struct Shadows {
    names: BTreeSet<String>,
    opaque: bool,
}

impl<'a> Visit<'a> for Shadows {
    fn visit_pat_ident(&mut self, pat: &'a syn::PatIdent) {
        self.names.insert(name(&pat.ident));
        visit::visit_pat_ident(self, pat);
    }

    fn visit_generic_param(&mut self, param: &'a syn::GenericParam) {
        match param {
            syn::GenericParam::Type(t) => {
                self.names.insert(name(&t.ident));
            }
            syn::GenericParam::Const(c) => {
                self.names.insert(name(&c.ident));
            }
            _ => {}
        }
        visit::visit_generic_param(self, param);
    }

    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if let Stmt::Item(item) = stmt {
            self.names.extend(forward::defined_names(item));
        }
        visit::visit_stmt(self, stmt);
    }

    fn visit_use_glob(&mut self, _: &'a syn::UseGlob) {
        self.opaque = true;
    }
    fn visit_item_macro(&mut self, _: &'a syn::ItemMacro) {
        self.opaque = true;
    }
    fn visit_item_mod(&mut self, _: &'a syn::ItemMod) {}
}

#[derive(Default)]
struct Module {
    shadows: Shadows,
    imports: BTreeSet<String>,
    descriptors: BTreeMap<String, u32>,
    support: Support,
}

type Edit = (usize, usize, String);

fn session_member(id: &syn::Ident) -> bool {
    matches!(
        name(id).as_str(),
        "StdinSession" | "StdoutSession" | "stdin_session" | "stdout_session"
    )
}

fn logged_file_member(tree: &UseTree) -> bool {
    match tree {
        UseTree::Group(g) => g.items.iter().any(logged_file_member),
        UseTree::Name(id) => id.ident == "Logged" || id.ident == "self",
        UseTree::Rename(id) => id.ident == "Logged" || id.ident == "self",
        UseTree::Glob(_) => true,
        UseTree::Path(p) => p.ident == "Logged",
    }
}

fn redirected(tree: &UseTree) -> Option<&syn::Ident> {
    let id = match tree {
        UseTree::Name(n) => &n.ident,
        UseTree::Rename(n) => &n.ident,
        _ => return None,
    };
    (id == "Errno" || session_member(id)).then_some(id)
}

impl Module {
    fn inspect(items: &[Item], edits: &mut Vec<Edit>) -> Self {
        let mut m = Self::default();
        let mut seen = BTreeSet::new();
        for item in items {
            m.shadows.visit_item(item);
            for ident in forward::defined_names(item) {
                if ident == "std" || !seen.insert(ident.clone()) {
                    m.shadows.names.insert(ident);
                }
            }
        }
        for item in items {
            if let Item::Const(c) = item
                && c.attrs.iter().all(|a| a.path().is_ident("doc"))
                && matches!(&*c.ty, Type::Path(ty) if ty.qself.is_none() && ty.path.is_ident("u32"))
                && let Some(n) = number(&c.expr)
            {
                m.descriptors.insert(name(&c.ident), n);
            }
            if let Item::Use(u) = item
                && u.attrs.is_empty()
                && (u.leading_colon.is_some() || m.visible("std"))
            {
                m.import(u, edits);
            }
        }
        files::adapt(items, &m.shadows, edits, &mut m.support);
        m
    }

    fn visible(&self, ident: &str) -> bool {
        !self.shadows.opaque && !self.shadows.names.contains(ident)
    }

    fn import(&mut self, u: &syn::ItemUse, edits: &mut Vec<Edit>) {
        let UseTree::Path(root) = &u.tree else { return };
        if root.ident != "std" {
            return;
        }
        match &*root.tree {
            UseTree::Name(id) if id.ident == "io" => {
                self.imports.insert("io".into());
            }
            UseTree::Rename(id) if id.ident == "io" => {
                self.imports.insert(name(&id.rename));
            }
            UseTree::Path(io) if io.ident == "io" => {
                let mut redirect = false;
                let mut leaf = |item: &UseTree| match item {
                    UseTree::Name(id) if id.ident == "self" => {
                        self.imports.insert("io".into());
                    }
                    UseTree::Rename(id) if id.ident == "self" => {
                        self.imports.insert(name(&id.rename));
                    }
                    _ => {
                        if let Some(id) = redirected(item) {
                            redirect = true;
                            self.support.sessions |= session_member(id);
                        }
                    }
                };
                match &*io.tree {
                    UseTree::Group(g) => g.items.iter().for_each(leaf),
                    other => leaf(other),
                }
                if redirect {
                    if let UseTree::Group(g) = &*io.tree {
                        // Redirect Rattle members, preserving std::io itself and
                        // every other import, including aliases and visibility.
                        // In particular, "self" must keep the genuine module.
                        let (special, ordinary): (Vec<_>, Vec<_>) =
                            g.items.iter().partition(|t| redirected(t).is_some());
                        if !ordinary.is_empty() {
                            let vis = &u.vis;
                            let split = quote::quote! {
                                { #(#ordinary),* };
                                #vis use crate::__rr_stdio::io::{ #(#special),* }
                            };
                            edits.push((
                                g.brace_token.span.open().byte_range().start,
                                g.brace_token.span.close().byte_range().end,
                                split.to_string(),
                            ));
                            return;
                        }
                    }
                    let start = u
                        .leading_colon
                        .map_or(root.ident.span(), |colon| colon.spans[0]);
                    edits.push((
                        start.byte_range().start,
                        io.ident.span().byte_range().end,
                        "crate::__rr_stdio::io".into(),
                    ));
                }
            }
            UseTree::Path(fs) if fs.ident == "fs" => {
                if let UseTree::Path(logged) = &*fs.tree
                    && logged.ident == "logged"
                {
                    let start = u
                        .leading_colon
                        .map_or(root.ident.span(), |colon| colon.spans[0]);
                    edits.push((
                        start.byte_range().start,
                        logged.ident.span().byte_range().end,
                        "crate::__rr_stdio::io::logged".into(),
                    ));
                    self.support.sessions = true;
                    self.support.files |= logged_file_member(&logged.tree);
                }
            }
            _ => {}
        }
    }

    fn member(&self, p: &syn::Path) -> bool {
        if p.segments.iter().any(|s| !s.arguments.is_none()) {
            return false;
        }
        let Some(first) = p.segments.first() else {
            return false;
        };
        let root = name(&first.ident);
        match p.segments.len() {
            2 => p.leading_colon.is_none() && self.visible(&root) && self.imports.contains(&root),
            3 => {
                root == "std"
                    && (p.leading_colon.is_some() || self.visible("std"))
                    && p.segments[1].ident == "io"
            }
            _ => false,
        }
    }

    fn descriptor(&self, expr: &Expr) -> Option<u32> {
        if let Expr::Path(p) = expr
            && p.qself.is_none()
            && let Some(ident) = p.path.get_ident()
        {
            let key = name(ident);
            return self
                .descriptors
                .get(&key)
                .copied()
                .filter(|_| self.visible(&key));
        }
        number(expr)
    }
}

#[derive(Default)]
struct Calls {
    module: Module,
    nested: Support,
    forwarded: BTreeMap<usize, Stream>,
    edits: Vec<Edit>,
    unsupported: Option<usize>,
    count: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    Input,
    Output,
}

impl Stream {
    fn for_fd(fd: u32) -> Option<Self> {
        match fd {
            0 => Some(Self::Input),
            1 | 2 => Some(Self::Output),
            _ => None,
        }
    }
}

fn start(path: &syn::Path) -> usize {
    path.leading_colon
        .map_or(path.segments[0].ident.span(), |p| p.spans[0])
        .byte_range()
        .start
}

impl<'a> Visit<'a> for Calls {
    fn visit_item_mod(&mut self, item: &'a syn::ItemMod) {
        if let Some((_, items)) = &item.content {
            let inner = Module::inspect(items, &mut self.edits);
            let outer = std::mem::replace(&mut self.module, inner);
            visit::visit_item_mod(self, item);
            self.nested.include(self.module.support);
            self.module = outer;
        }
    }

    fn visit_path(&mut self, path: &'a syn::Path) {
        if self.module.member(path)
            && let Some(id) = path.segments.last()
            && (id.ident == "Errno" || session_member(&id.ident))
        {
            self.module.support.sessions |= session_member(&id.ident);
            self.edits.push((
                start(path),
                id.ident.span().byte_range().end,
                format!("crate::__rr_stdio::io::{}", id.ident),
            ));
        } else if path.segments.len() >= 4
            && path.segments[0].ident == "std"
            && path.segments[1].ident == "fs"
            && path.segments[2].ident == "logged"
            && path.segments.iter().take(3).all(|s| s.arguments.is_none())
            && (path.leading_colon.is_some() || self.module.visible("std"))
        {
            self.module.support.sessions = true;
            self.module.support.files |= path.segments[3].ident == "Logged";
            self.edits.push((
                start(path),
                path.segments[2].ident.span().byte_range().end,
                "crate::__rr_stdio::io::logged".into(),
            ));
        }
        visit::visit_path(self, path);
    }

    fn visit_expr_call(&mut self, call: &'a syn::ExprCall) {
        if let Expr::Path(f) = &*call.func
            && f.qself.is_none()
            && self.module.member(&f.path)
        {
            let id = &f.path.segments.last().unwrap().ident;
            let (prefix, expected) = match name(id).as_str() {
                "read" => ("crate::__rr_stdio::read(", Stream::Input),
                "write" => ("crate::__rr_stdio::write((", Stream::Output),
                "write_all" => ("crate::__rr_stdio::write_all((", Stream::Output),
                "read_vectored" => ("crate::__rr_stdio::read_vectored(", Stream::Input),
                "write_vectored" => ("crate::__rr_stdio::write_vectored((", Stream::Output),
                _ => return visit::visit_expr_call(self, call),
            };
            let actual = call.args.first().and_then(|arg| {
                self.module
                    .descriptor(arg)
                    .and_then(Stream::for_fd)
                    .or_else(|| {
                        let Expr::Path(p) = arg else { return None };
                        self.forwarded.get(&start(&p.path)).copied()
                    })
            });
            if call.args.len() != 2 || actual != Some(expected) {
                self.unsupported = Some(start(&f.path));
                return;
            }
            let stream = match expected {
                Stream::Input => "stdin",
                Stream::Output => "stdout, ::std::io::stderr)",
            };
            // Pass constructors as function pointers so the original
            // arguments still evaluate before the selected stream is opened.
            let pos = start(&f.path);
            let member = id.span().byte_range();
            let paren = call.paren_token.span.open().byte_range();
            self.edits.extend([
                (pos, pos, prefix.into()),
                (member.start, member.end, stream.into()),
                (paren.start, paren.end, ", ".into()),
            ]);
            self.count += 1;
        }
        visit::visit_expr_call(self, call);
    }
}

pub(super) fn adapt(
    rust: &mut String,
    sources: &BTreeMap<PathBuf, String>,
    path: &Path,
    support: &mut Support,
) -> Result<usize> {
    if !["io", "logged", "close", "remove", "rename"]
        .iter()
        .any(|key| rust.contains(key))
    {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    let mut calls = Calls::default();
    calls.module = Module::inspect(&file.items, &mut calls.edits);
    calls.visit_file(&file);
    if calls.unsupported.is_some() {
        let forwarded = closed::arguments(&file, &calls.module, sources, path);
        if !forwarded.is_empty() {
            calls = Calls {
                forwarded,
                ..Calls::default()
            };
            calls.module = Module::inspect(&file.items, &mut calls.edits);
            calls.visit_file(&file);
        }
    }
    if let Some(pos) = calls.unsupported {
        return Err(Diagnostic::at(
            "stdio",
            "expected stdin (0) for reads or stdout/stderr (1/2) for writes, directly or via a private helper with only known callers",
            rust,
            pos,
        ));
    }
    if calls.edits.is_empty() {
        return Ok(0);
    }
    // The extension is scoped per call. Don't let another input file
    // bring it into scope independently of the checked call sites.
    let mut required = calls.module.support;
    required.include(calls.nested);
    if (required.file_paths || required.unix_close)
        && !support.file_paths
        && !support.unix_close
        && sources.values().any(|text| text.contains("__rr_stdio"))
    {
        return Err(Diagnostic::new(
            "stdio",
            "reserved file support module name",
        ));
    }
    let mut result = String::new();
    let mut cursor = 0;
    calls.edits.sort_by_key(|e| e.0);
    for (start, end, replacement) in calls.edits {
        result.push_str(
            rust.get(cursor..start).ok_or_else(|| {
                Diagnostic::new("stdio", "overlapping standard stream adaptations")
            })?,
        );
        result.push_str(&replacement);
        cursor = end;
    }
    result.push_str(&rust[cursor..]);
    *rust = result;
    support.include(required);
    Ok(calls.count.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapt(rust: &mut String) -> Result<usize> {
        super::adapt(
            rust,
            &BTreeMap::new(),
            Path::new("lib.rt"),
            &mut Support::default(),
        )
    }

    #[test]
    fn rejects_nonstandard_or_unproven_descriptors_without_partial_edits() {
        for arg in [
            "0", "3", "value", "1 + 0", "file()", "DYNAMIC", "WRONG", "LATE",
        ] {
            let original = format!(
                "use std::io; const WRONG:u32=77; static DYNAMIC:u32=1;
                 fn f(value:u32){{ io::write(1,b\"a\"); io::write({arg},b\"b\"); }}"
            );
            let mut rust = original.clone();
            assert_eq!(adapt(&mut rust).unwrap_err().code, "stdio");
            assert_eq!(rust, original);
        }
        let mut read = "fn f(){ std::io::read(1, &mut [0]); }".to_owned();
        assert_eq!(adapt(&mut read).unwrap_err().code, "stdio");
        let mut shadow =
            "const FD:u32=1; fn f<const FD:u32>() {std::io::write(FD,b\"\");}".to_owned();
        assert_eq!(adapt(&mut shadow).unwrap_err().code, "stdio");
    }

    #[test]
    fn respects_module_boundaries_and_custom_names() {
        for original in [
            "use other::io; fn f() { io::write(1, b\"x\"); }",
            "use other::io; fn send(fd: u32) { io::write(fd, b\"x\"); } fn go() { send(1); }",
            "mod std {} fn send(fd: u32) { std::io::write(fd, b\"x\"); } fn go() { send(2); }",
            "use local as std; fn f() { std::io::write(1, b\"x\"); }",
            "use std::io; fn f() { use local as io; io::write(1, b\"x\"); }",
            "use std::io; mod child { fn f() { io::read(0, buf); } }",
            "use mine::*; fn f() { io::write(1, data); }",
            "mod std {} use std::io::Errno; fn f() { std::io::write(2, data); }",
            "mod std {} use std::fs::logged::Printer; fn f() { std::io::stdin_session(); }",
            "use local as io; fn f() { io::stdout_session(); }",
            "use std::io; fn f() { use mine as io; io::stdin_session(); }",
            "fn f(){ log!(std::io::write(1, data)); } // io::read(0, _)",
            "fn f(){ let _ = \"std::io::read(0, buf)\"; }",
        ] {
            let mut rust = original.to_owned();
            assert_eq!(adapt(&mut rust).unwrap(), 0, "{original}");
            assert_eq!(rust, original);
        }
    }

    #[test]
    fn file_operations_are_scoped_and_selected_independently() {
        let mut rust = r#"
            mod local {
                use ::std::fs::{File as Handle, OpenOptions as Builder};
                fn run() -> std::io::Result<()> {
                    let mut builder = Builder::new();
                    let dest = builder.open("entry")?;
                    dest.close()?;
                    let owner = Handle::create("scratch")?;
                    Handle::close(owner)?;
                    ::std::fs::File::remove("scratch")
                }
            }
        "#
        .to_owned();
        let mut support = Support::default();
        super::adapt(
            &mut rust,
            &BTreeMap::new(),
            Path::new("lib.rt"),
            &mut support,
        )
        .unwrap();
        assert!(support.unix_close && support.file_paths);
        assert!(!support.sessions);
        assert_eq!(
            rust.matches("use crate::__rr_stdio::file::Logged as _;")
                .count(),
            3
        );
        install(&mut rust, support).unwrap();
        assert_eq!(rust.matches("::crabsden_unix::close(self)").count(), 1);
        forward::parse(&rust).unwrap();
    }

    #[test]
    fn only_proven_file_operations_enable_support() {
        for original in [
            "struct File; fn f(x: File){ x.close(); File::remove(p); }",
            "use other::File; fn f(){ File::rename(p, q); }",
            "use std::fs::File; fn f<File>(x: File){ x.close(); File::remove(p); }",
            "use std::fs::File; fn f(){ File::remove(p); type File = Other; }",
            "use std::fs::File; fn f(x: File){ let x = make(); x.close(); }",
            "use std::fs::File; fn f(x: &File){ x.close(); }",
            "use std::fs::File; fn f(x: File){ x.close(1); File::remove(p, q); }",
            "use std::fs::File; fn f(x: File){ x.close::<()>(); File::rename(p); }",
            "use std::fs::File; fn f(x: File){ let op = File::close; op(x); }",
            "use std::fs::File; fn f(){ let x = factory(); x.close(); }",
            "use std::fs::File; fn f(){ let x = File::custom(p)?; x.close(); }",
            "use std::fs::File; fn f(x: File){ hide!(); x.close(); }",
            "use std::fs::File; fn f(x: File){ if let bind!() = y { x.close(); } }",
            "use std::fs::File; mod child { fn f(x: File){ x.close(); } }",
            "use std::fs::File; trait Other { fn remove(); } fn f(){ File::remove(p); }",
            "use std::fs::File; use other::Trait; fn f(x: File){ x.close(); }",
            "use std::fs::File; use other::*; fn f(x: File){ x.close(); }",
            "mod std {} fn f(x: std::fs::File){ x.close(); }",
            "fn f(){ log!(std::fs::File::remove(p)); }",
        ] {
            let mut rust = original.to_owned();
            assert_eq!(adapt(&mut rust).unwrap(), 0, "{original}");
            assert_eq!(rust, original);
        }
        let mut rust = "use std::fs::logged::Logged; fn f(x: Custom) { x.close(); }".to_owned();
        let mut support = Support::default();
        super::adapt(
            &mut rust,
            &BTreeMap::new(),
            Path::new("lib.rt"),
            &mut support,
        )
        .unwrap();
        assert!(support.files && !support.unix_close && !support.file_paths);
        install(&mut rust, support).unwrap();
        assert!(!rust.contains("crabsden_unix"));
    }

    #[test]
    fn siblings_cannot_import_the_private_file_extension() {
        let original = "fn f(x: std::fs::File) { x.close(); }";
        let mut rust = original.to_owned();
        let sources = BTreeMap::from([
            (PathBuf::from("lib.rt"), rust.clone()),
            (
                PathBuf::from("other.rt"),
                "use crate::__rr_stdio::file::Logged;".to_owned(),
            ),
        ]);
        let mut support = Support::default();
        let err = super::adapt(&mut rust, &sources, Path::new("lib.rt"), &mut support).unwrap_err();
        assert_eq!(err.code, "stdio");
        assert_eq!(rust, original);
        assert!(!support.unix_close);
    }

    #[test]
    fn support_must_not_shadow_the_original_crate() {
        for original in [
            "mod __rr_stdio {}",
            "use foo as __rr_stdio;",
            "struct __rr_stdio;",
        ] {
            let mut rust = original.to_owned();
            assert_eq!(
                install(&mut rust, Support::default()).unwrap_err().code,
                "stdio"
            );
            assert_eq!(rust, original);
        }
    }
}
