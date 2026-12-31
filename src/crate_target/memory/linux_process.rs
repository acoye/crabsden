//! A closed native entry can own its Linux descriptor namespace. Only the
//! checked operations below may observe it. No external handles, callbacks,
//! workers, arbitrary macros or other filesystem clients can share it.
use super::{Edit, edit, integer_name};
use crate::{forward::name, reverse};
use std::collections::{BTreeMap, BTreeSet};
use syn::{BinOp, Expr, ExprCall, Item, Lit, Pat, Stmt, parse_quote, spanned::Spanned};

pub(crate) const OBLIGATION: &str = "The Linux process adapter uses a private descriptor table initialized with standard streams. Closing a standard stream revokes its logical number only. Duplication requires spare host capacity. Review filesystem effects including rename, descriptor inheritance and aliases, poll, blocking, signals, error mapping and host clock differences. Invalid null requests are checked locally. No syscall trace, scheduling policy or kernel proof carries over.";

pub(super) const SUPPORT: &str = "\nuse ::crabsden_unix as linux;\n";

pub(crate) const PIPE_OBLIGATION: &str = "Checked pipe endpoints use two little-endian logical descriptors in an eight-byte output buffer. F_DUPFD selects a free logical slot at or above the requested minimum. Review host descriptor limits, pipe capacity, short transfers, blocking, EOF and broken-pipe signal behavior.";

pub(crate) const TRANSFER_OBLIGATION: &str = "Linux tee copies pipe contents without consuming them. Splice consumes the transferred bytes. Each call uses distinct checked pipes, zero flags and no offsets. Check blocking, short counts, EOF, interruptions, broken pipes and kernel support on the target.";

fn number(expr: &Expr) -> Option<u32> {
    let Expr::Lit(l) = expr else { return None };
    let Lit::Int(n) = &l.lit else { return None };
    if !l.attrs.is_empty() || !matches!(n.suffix(), "" | "u32") {
        return None;
    }
    n.base10_parse().ok()
}

fn bytes(e: &Expr) -> Option<Vec<u8>> {
    let Expr::Lit(l) = e else { return None };
    let Lit::ByteStr(s) = &l.lit else { return None };
    (l.attrs.is_empty() && s.suffix().is_empty()).then(|| s.value())
}

fn path(e: &Expr) -> bool {
    bytes(e).is_some_and(|b| std::ffi::CStr::from_bytes_with_nul(&b).is_ok())
}

fn id(e: &Expr) -> Option<String> {
    let Expr::Path(p) = e else { return None };
    if !p.attrs.is_empty() || p.qself.is_some() {
        return None;
    }
    Some(name(p.path.get_ident()?))
}

fn available(s: &str) -> bool {
    !integer_name(s)
        && !matches!(
            s,
            "std" | "linux" | "main" | "Some" | "None" | "crabsden_unix"
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Reader,
    Writer,
}

#[derive(Default)]
struct Plan {
    duplicates: BTreeSet<u32>,
    // Keep an endpoint's origin even after close. An old binding must
    // never acquire ownership of a later pipe that reuses its number.
    pipes: BTreeMap<String, [bool; 2]>,
    bindings: BTreeMap<String, (String, End)>,
    pipe_duplicates: BTreeMap<u32, (String, End)>,
    pipe_transfer: bool,
    changes_standard_or_replaces: bool,
    constants: BTreeMap<String, u32>,
    // A literal pollfd can only refer to the current namespace, and must
    // not have been passed to another writer before inspection.
    arrays: BTreeMap<String, (u32, Option<[u8; 8]>)>,
    edits: Vec<Edit>,
}

fn array(e: &Expr) -> Option<(u32, Option<[u8; 8]>)> {
    match e {
        Expr::Repeat(a) if a.attrs.is_empty() && number(&a.expr)? <= 255 => {
            Some((number(&a.len)?, None))
        }
        Expr::Array(a) if a.attrs.is_empty() => {
            let b: Vec<_> = a
                .elems
                .iter()
                .map(|e| u8::try_from(number(e)?).ok())
                .collect::<Option<_>>()?;
            Some((b.len().try_into().ok()?, b.try_into().ok()))
        }
        _ => None,
    }
}

impl Plan {
    fn value(&self, e: &Expr) -> Option<u32> {
        number(e).or_else(|| self.constants.get(&id(e)?).copied())
    }

    fn output(&mut self, e: &Expr) -> Option<(u32, Option<[u8; 8]>)> {
        let Expr::Reference(r) = e else { return None };
        if !r.attrs.is_empty() || r.mutability.is_none() {
            return None;
        }
        if let Some(key) = id(&r.expr) {
            if self.pipes.contains_key(&key) {
                return None;
            }
            let (len, data) = self.arrays.get_mut(&key)?;
            Some((*len, data.take()))
        } else {
            array(&r.expr)
        }
    }

    // Accept exactly the two full-width little-endian decodes. Neither
    // an isolated low byte nor a permutation identifies an owned endpoint.
    fn decode(&self, expr: &Expr) -> Option<(String, End)> {
        let Expr::Call(call) = expr else { return None };
        let Expr::Array(a) = call.args.first()? else {
            return None;
        };
        let Expr::Index(index) = a.elems.first()? else {
            return None;
        };
        let source = &index.expr;
        let key = id(source)?;
        let end = if *expr
            == parse_quote!(u32::from_le_bytes([#source[0], #source[1], #source[2], #source[3]]))
        {
            End::Reader
        } else if *expr
            == parse_quote!(u32::from_le_bytes([#source[4], #source[5], #source[6], #source[7]]))
        {
            End::Writer
        } else {
            return None;
        };
        self.pipes.get(&key)?[end as usize].then_some((key, end))
    }

    // Return the direction of a live pipe descriptor and revoke all its
    // aliases when closing it. F_DUPFD owns a separate descriptor.
    fn endpoint(&mut self, fd: &Expr, close: bool) -> Option<(String, End)> {
        if let Some(n) = self.value(fd) {
            return if close {
                self.pipe_duplicates.remove(&n)
            } else {
                self.pipe_duplicates.get(&n).cloned()
            };
        }
        let (key, end) = if let Some(key) = id(fd) {
            self.bindings.get(&key)?.clone()
        } else {
            self.decode(fd)?
        };
        let live = &mut self.pipes.get_mut(&key)?[end as usize];
        if !*live {
            return None;
        }
        *live = !close;
        Some((key, end))
    }

    fn transfer(&mut self, fd: &Expr, direction: End) -> bool {
        self.value(fd).is_some_and(|n| n <= 2)
            || self
                .endpoint(fd, false)
                .is_some_and(|(_, end)| end == direction)
    }

    // A duplicated fd outlives its source, but retains the original pipe's
    // identity and direction. Numeric inequalities do not establish this.
    fn between_pipes(&mut self, from: &Expr, to: &Expr, count: &Expr, flags: &Expr) -> Option<()> {
        let (source, End::Reader) = self.endpoint(from, false)? else {
            return None;
        };
        let (destination, End::Writer) = self.endpoint(to, false)? else {
            return None;
        };
        let Expr::Lit(syn::ExprLit {
            lit: Lit::Int(n),
            attrs,
        }) = count
        else {
            return None;
        };
        if source == destination
            || self.value(flags)? != 0
            || !attrs.is_empty()
            || !matches!(n.suffix(), "" | "usize")
            || n.base10_parse::<u64>().is_err()
        {
            return None;
        }
        self.pipe_transfer = true;
        Some(())
    }

    // Only the false branch of this comparison can continue. In an OR
    // chain it also dominates every subsequent operand. Never infer that
    // a minimum passed to F_DUPFD is its actual returned descriptor.
    fn pipe_guard(&mut self, b: &syn::ExprBinary, c: &ExprCall) -> Option<()> {
        if !c.attrs.is_empty() || !matches!(b.op, BinOp::Ne(_)) {
            return None;
        }
        let result = number(&b.right)?;
        let args = c.args.iter().collect::<Vec<_>>();
        match args.as_slice() {
            [out] if *c.func == parse_quote!(linux::pipe) && result == 0 => {
                let Expr::Reference(r) = out else { return None };
                let key = id(&r.expr)?;
                if self.output(out)?.0 != 8 {
                    return None;
                }
                self.pipes.insert(key, [true; 2]);
            }
            [fd, cmd, minimum] if *c.func == parse_quote!(linux::fcntl_dupfd) => {
                let end = self.endpoint(fd, false)?;
                if self.value(cmd)? != 0
                    || self.value(minimum)? > result
                    || !(3..=i32::MAX as u32).contains(&result)
                    || self.pipe_duplicates.insert(result, end).is_some()
                {
                    return None;
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn sleep(&mut self, req: &Expr, rem: &Expr) -> Option<()> {
        if *req != parse_quote!(None) {
            let Expr::Call(c) = req else { return None };
            let input = c.args.first()?;
            if *req != parse_quote!(Some(#input)) {
                return None;
            }
            let Expr::Reference(r) = input else {
                return None;
            };
            if !r.attrs.is_empty() || r.mutability.is_some() || array(&r.expr)?.0 != 16 {
                return None;
            }
        }
        if *rem != parse_quote!(None) {
            let Expr::Call(c) = rem else { return None };
            let out = c.args.first()?;
            if *rem != parse_quote!(Some(#out)) || self.output(out)?.0 != 16 {
                return None;
            }
        }
        Some(())
    }

    fn syscall(&mut self, c: &ExprCall, unchecked: bool, sign_only: bool) -> Option<()> {
        if !c.attrs.is_empty() {
            return None;
        }
        let Expr::Path(p) = &*c.func else { return None };
        let method = &p.path.segments.last()?.ident;
        if *c.func != parse_quote!(linux::#method) {
            return None;
        }
        let op = name(method);
        if matches!(op.as_str(), "dup2" | "close") != unchecked {
            return None;
        }
        let args = c.args.iter().collect::<Vec<_>>();
        let cwd = Some((-100i32) as u32);
        let valid = match (op.as_str(), args.as_slice()) {
            ("open", [file, flags, mode]) if sign_only => {
                path(file) && matches!(self.value(flags)?, 0 | 0x100) && self.value(mode)? == 0
            }
            ("openat", [dir, file, flags, mode]) if sign_only => {
                self.value(dir) == cwd
                    && path(file)
                    && matches!(self.value(flags)?, 0 | 0x100)
                    && self.value(mode)? == 0
            }
            ("renameat2", [a, src, b, dst, flags]) => {
                self.value(a) == cwd
                    && self.value(b) == cwd
                    && path(src)
                    && path(dst)
                    && self.value(flags)? == 0
            }
            ("readlink", [file, out, n]) => {
                path(file) && self.value(n)? > 0 && self.output(out)?.0 == self.value(n)?
            }
            ("fstat", [fd, out]) => self.value(fd)? <= 2 && self.output(out)?.0 == 144,
            ("read", [fd, out]) => self.transfer(fd, End::Reader) && self.output(out).is_some(),
            ("write", [fd, data]) => self.transfer(fd, End::Writer) && bytes(data).is_some(),
            ("tee", [from, to, count, flags]) => {
                self.between_pipes(from, to, count, flags).is_some()
            }
            ("splice", [from, offset_in, to, offset_out, count, flags]) => {
                **offset_in == parse_quote!(None)
                    && **offset_out == parse_quote!(None)
                    && self.between_pipes(from, to, count, flags).is_some()
            }
            ("close", [fd]) => {
                if self.value(fd).is_some_and(|n| n <= 2) {
                    self.changes_standard_or_replaces = true;
                    true
                } else {
                    self.endpoint(fd, true).is_some()
                }
            }
            ("dup2", [fd, to]) => {
                self.changes_standard_or_replaces = true;
                self.value(fd)? <= 2 && (3..=i32::MAX as u32).contains(&self.value(to)?)
            }
            ("poll", [out, n, timeout]) => {
                let (_, pollfd) = self.output(out)?;
                let [a, b, c, d, events, 0, 0, 0] = pollfd? else {
                    return None;
                };
                let fd = u32::from_le_bytes([a, b, c, d]);
                self.value(n)? == 1
                    && self.value(timeout).is_some()
                    && events & !7 == 0
                    && (fd <= 2 || self.duplicates.contains(&fd))
            }
            ("nanosleep", [req, rem]) => self.sleep(req, rem).is_some(),
            ("clock_nanosleep", [clock, flags, req, rem]) => {
                self.value(clock)? == 1
                    && self.value(flags)? == 1
                    && **rem == parse_quote!(None)
                    && self.sleep(req, rem).is_some()
            }
            ("sched_getattr", [pid, buf, n, flags]) if sign_only => {
                self.value(pid).is_some()
                    && **buf == parse_quote!(None)
                    && self.value(n)? == 0
                    && self.value(flags)? == 0
            }
            ("gettid" | "getpid", []) => true,
            _ => false,
        };
        valid.then_some(())
    }

    fn operand(&mut self, e: &Expr, sign_only: bool) -> Option<()> {
        match e {
            Expr::Call(_) if *e == parse_quote!(std::process::id()) => Some(()),
            Expr::Call(c) => self.syscall(c, false, sign_only),
            Expr::Unsafe(u) if u.attrs.is_empty() => {
                let [Stmt::Expr(Expr::Call(c), None)] = u.block.stmts.as_slice() else {
                    return None;
                };
                self.syscall(c, true, sign_only)?;
                self.edits
                    .push(edit(&u.unsafe_token, "linux-descriptor", String::new()));
                Some(())
            }
            Expr::Index(i) if i.attrs.is_empty() => {
                (number(&i.index)? < self.arrays.get(&id(&i.expr)?)?.0).then_some(())
            }
            Expr::Unary(u) if u.attrs.is_empty() && matches!(u.op, syn::UnOp::Neg(_)) => {
                number(&u.expr).map(|_| ())
            }
            _ => self.value(e).map(|_| ()),
        }
    }

    fn condition(&mut self, e: &Expr) -> Option<()> {
        let Expr::Binary(b) = e else { return None };
        if !b.attrs.is_empty() {
            return None;
        }
        if let Expr::Call(c) = &*b.left
            && (*c.func == parse_quote!(linux::pipe) || *c.func == parse_quote!(linux::fcntl_dupfd))
        {
            return self.pipe_guard(b, c);
        }
        match b.op {
            BinOp::Or(_) => {
                self.condition(&b.left)?;
                self.condition(&b.right)
            }
            BinOp::Eq(_)
            | BinOp::Ne(_)
            | BinOp::Lt(_)
            | BinOp::Le(_)
            | BinOp::Gt(_)
            | BinOp::Ge(_) => {
                let sign =
                    matches!(b.op, BinOp::Ge(_) | BinOp::Lt(_)) && number(&b.right) == Some(0);
                self.operand(&b.left, sign)?;
                self.operand(&b.right, false)?;
                // On fallthrough from "dup2(...) != destination", the
                // duplicate is guaranteed live, including an OR chain.
                if matches!(b.op, BinOp::Ne(_))
                    && let Expr::Unsafe(u) = &*b.left
                    && let [Stmt::Expr(Expr::Call(c), _)] = u.block.stmts.as_slice()
                    && c.args.len() == 2
                    && self.value(&c.args[1]) == self.value(&b.right)
                {
                    let fd = self.value(&b.right)?;
                    self.duplicates.insert(fd);
                }
                Some(())
            }
            _ => None,
        }
    }

    fn body(&mut self, statements: &[Stmt]) -> Option<()> {
        let (last, guards) = statements.split_last()?;
        for s in guards {
            match s {
                Stmt::Local(l) if l.attrs.is_empty() => {
                    let Pat::Ident(p) = &l.pat else { return None };
                    let key = name(&p.ident);
                    let init = l.init.as_ref()?;
                    if !p.attrs.is_empty()
                        || p.by_ref.is_some()
                        || p.subpat.is_some()
                        || init.diverge.is_some()
                        || !available(&key)
                        || self.constants.contains_key(&key)
                        || self.bindings.contains_key(&key)
                        || self.arrays.contains_key(&key)
                    {
                        return None;
                    }
                    if p.mutability.is_some() {
                        self.arrays.insert(key, array(&init.expr)?);
                    } else {
                        self.bindings.insert(key, self.decode(&init.expr)?);
                    }
                }
                Stmt::Expr(Expr::If(i), None) if i.attrs.is_empty() && i.else_branch.is_none() => {
                    let [Stmt::Expr(Expr::Return(r), _)] = i.then_branch.stmts.as_slice() else {
                        return None;
                    };
                    if !r.attrs.is_empty() || self.value(r.expr.as_ref()?)? > 255 {
                        return None;
                    }
                    self.condition(&i.cond)?;
                }
                _ => return None,
            }
        }
        let Stmt::Expr(e, None) = last else {
            return None;
        };
        if let Expr::Call(c) = e {
            let status = c.args.first()?;
            if *e != parse_quote!(linux::exit_group(#status)) || number(status)? > 255 {
                return None;
            }
        } else if number(e)? > 255 {
            return None;
        }
        Some(())
    }
}

pub(super) fn adapt(source: &str, preview: &str, file: &syn::File) -> Option<Vec<Edit>> {
    if file.shebang.is_some() || file.attrs.iter().any(|a| !a.path().is_ident("doc")) {
        return None;
    }
    let mut plan = Plan::default();
    let mut import = None;
    let mut entry = None;
    for item in &file.items {
        match item {
            Item::Use(_)
                if import.is_none()
                    && *item
                        == parse_quote!(
                            use std::os::linux;
                        ) =>
            {
                import = Some(item)
            }
            Item::Fn(f)
                if entry.is_none()
                    && f.sig == parse_quote!(fn main()->u8)
                    && f.attrs.iter().all(|a| {
                        matches!(
                            a.path().get_ident().map(name).as_deref(),
                            Some("unconfined" | "never_panics" | "doc")
                        )
                    }) =>
            {
                entry = Some(f)
            }
            Item::Const(c) => {
                let key = name(&c.ident);
                let idx = &c.ident;
                let expr = &c.expr;
                if !available(&key)
                    || *item != parse_quote!(const #idx:u32=#expr;)
                    || plan.constants.insert(key, number(expr)?).is_some()
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let body = &entry?.block;
    let range = body.span().byte_range();
    if source.get(range.clone())? != preview.get(range)? {
        return None;
    }
    plan.body(&body.stmts)?;
    if plan.edits.is_empty() && plan.pipes.is_empty() {
        return None;
    }
    // A standard close permits low-slot reuse. A dup2 can overwrite an
    // endpoint without going through close. Exclude both in pipe programs.
    if !plan.pipes.is_empty() && plan.changes_standard_or_replaces {
        return None;
    }
    let mut checked = source.to_owned();
    for (change, _) in &plan.edits {
        checked.replace_range(change.range.clone(), "      ");
    }
    reverse::project(&checked).ok()?;
    let profile = if plan.pipe_transfer {
        "linux-process-transfer"
    } else if plan.pipes.is_empty() {
        "linux-process"
    } else {
        "linux-process-pipe"
    };
    plan.edits.push(edit(import?, profile, String::new()));
    Some(plan.edits)
}

#[cfg(test)]
mod tests {
    use crate::crate_target::memory::prepare;

    const ENTRY: &str = r#"
use std::os::linux;
const SPARE: u32=6;
#[unconfined]
fn main()->u8 {
    if linux::open(b"x\0", 256, 0) < 0 {return 9}
    if unsafe { linux::dup2(2, SPARE) } != 6 {return 8}
    let mut buffer=[6,0,0,0,4,0,0,0];
    if linux::poll(&mut buffer,1,1) != 1 || buffer[6] != 4 {return 7}
    if unsafe { linux::close(2) } != 0 {return 6}
    linux::exit_group(5)
}
"#;

    #[test]
    fn native_entry_keeps_the_calls_and_exact_source_coordinates() {
        let (body, edits) = prepare(ENTRY, false).unwrap();
        assert_eq!(edits.len(), 3);
        assert_eq!(edits[0].operation, "linux-process");
        assert!(body.contains("use ::crabsden_unix as linux;"));
        for change in &edits[1..] {
            assert_eq!(change.operation, "linux-descriptor");
            assert_eq!(&ENTRY[change.range.clone()], "unsafe");
        }
        let start = ENTRY.find("linux::poll").unwrap();
        assert!(body[start..].starts_with("linux::poll"));
        assert!(prepare(ENTRY, true).unwrap().1.is_empty());
    }

    #[test]
    fn rejects_opaque_control_flow_invalid_arguments_and_unproven_origins() {
        for changed in [
            ENTRY.replace("use std", "use local"),
            ENTRY.replace("fn main", "fn other"),
            ENTRY.replace("fn main", "fn helper() {} fn main"),
            ENTRY.replace("fn main", "#[cfg(test)] fn main"),
            ENTRY.replace("fn main", "unsafe fn main"),
            ENTRY.replace("256, 0", "257, 0"),
            ENTRY.replace("256, 0", "256, 1"),
            ENTRY.replace(r"x\0", "x"),
            ENTRY.replace(" < 0", " == 3"),
            ENTRY.replace("!= 6", "!= 7"),
            ENTRY.replace("!= 6", "== 6"),
            ENTRY.replace("dup2(2", "dup2(3"),
            ENTRY.replace("SPARE: u32=6", "SPARE: u32=1"),
            ENTRY.replace("close(2)", "close(7)"),
            ENTRY.replace("unsafe { linux::close", "unsafe { opaque(); linux::close"),
            ENTRY.replace("linux::close", "linux::pipe"),
            ENTRY.replace("linux::poll", "other::poll"),
            ENTRY.replace("1,1)", "2,1)"),
            ENTRY.replace("[6,0", "[5,0"),
            ENTRY.replace("4,0,0,0", "4,0,1,0"),
            ENTRY.replace("buffer[6]", "buffer[8]"),
            ENTRY.replace(
                "if linux::poll",
                "if linux::read(1,&mut buffer)<0{return 4} if linux::poll",
            ),
            ENTRY.replace("if linux::poll", "log!(buffer); if linux::poll"),
            ENTRY.replace(
                "if linux::poll",
                "if linux::sched_getattr(1,None,0,0)==0{return 1} if linux::poll",
            ),
            ENTRY.replace(
                "if linux::poll",
                "if linux::sched_getattr(1,Some(&mut buffer),8,0)<0{return 1} if linux::poll",
            ),
            ENTRY.replace(
                "if linux::poll",
                "if linux::nanosleep(Some(&[0; 8]),None)<0{return 1} if linux::poll",
            ),
        ] {
            assert_ne!(changed, ENTRY);
            assert!(prepare(&changed, false).unwrap().1.is_empty(), "{changed}");
        }
    }
}
