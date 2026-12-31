//! Fuse a read-only Linux open and exactly one ignored close. The file
//! descriptor is never exposed. Keep the path and both result branches intact.
use super::{Edit, MemoryEdit, edit, integer, integer_name, local};
use crate::{forward::name, reverse};
use std::collections::{BTreeMap, BTreeSet};
use syn::{Expr, Ident, Item, ItemFn, Lit, Pat, Stmt, Type, parse_quote, spanned::Spanned};

// A short private import keeps every replacement within its source span.
pub(super) const SUPPORT: &str = "\nuse ::crabsden_unix::probe as __rr_open;\n";

fn available(id: &Ident) -> bool {
    let n = name(id);
    !integer_name(&n)
        && !matches!(
            n.as_str(),
            "std" | "linux" | "bool" | "crabsden_unix" | "__rr_open"
        )
        && syn::parse_str::<Ident>(&id.to_string()).is_ok()
}

fn literal(expr: &Expr) -> Option<&Lit> {
    let Expr::Lit(e) = expr else { return None };
    e.attrs.is_empty().then_some(&e.lit)
}

fn number(expr: &Expr, ty: &str) -> Option<u32> {
    let Lit::Int(n) = literal(expr)? else {
        return None;
    };
    if !n.suffix().is_empty() && n.suffix() != ty {
        return None;
    }
    n.base10_parse().ok()
}

fn path_bytes(expr: &Expr) -> bool {
    if let Some(Lit::ByteStr(s)) = literal(expr) {
        return s.suffix().is_empty() && std::ffi::CStr::from_bytes_with_nul(&s.value()).is_ok();
    }
    let Expr::Reference(r) = expr else {
        return false;
    };
    let Expr::Array(a) = &*r.expr else {
        return false;
    };
    r.attrs.is_empty()
        && r.mutability.is_none()
        && a.attrs.is_empty()
        && !a.elems.is_empty()
        && a.elems.iter().enumerate().all(|(i, e)| {
            let b = match literal(e) {
                Some(Lit::Byte(b)) if b.suffix().is_empty() => b.value(),
                _ => match number(e, "u8").and_then(|n| u8::try_from(n).ok()) {
                    Some(b) => b,
                    None => return false,
                },
            };
            (b == 0) == (i + 1 == a.elems.len())
        })
}

#[derive(Clone, Copy, PartialEq)]
enum Value {
    Path,
    Flags,
    Mode,
}

type Constants = BTreeMap<String, Value>;

fn value(e: &Expr, scopes: &[&Constants]) -> Option<Value> {
    if let Expr::Path(p) = e {
        if p.qself.is_some() || !p.attrs.is_empty() {
            return None;
        }
        let id = name(p.path.get_ident()?);
        return scopes.iter().find_map(|scope| scope.get(&id)).copied();
    }
    if path_bytes(e) {
        return Some(Value::Path);
    }
    match number(e, "u32")? {
        0x100 => Some(Value::Flags),
        0 => Some(Value::Mode),
        _ => None,
    }
}

fn define(stmt: &Stmt, constants: &mut Constants) -> Option<()> {
    let (id, ty, expr) = match stmt {
        Stmt::Item(Item::Const(c))
            if c.attrs.is_empty()
                && c.generics == Default::default()
                && matches!(c.vis, syn::Visibility::Inherited) =>
        {
            (&c.ident, Some(&*c.ty), &*c.expr)
        }
        Stmt::Local(l) if l.attrs.is_empty() => {
            let init = l.init.as_ref()?;
            if init.diverge.is_some() {
                return None;
            }
            let (pat, ty) = match &l.pat {
                Pat::Type(t) if t.attrs.is_empty() => (&*t.pat, Some(&*t.ty)),
                p => (p, None),
            };
            let Pat::Ident(i) = pat else { return None };
            let id = &i.ident;
            if *pat != parse_quote!(#id) {
                return None;
            }
            (id, ty, &*init.expr)
        }
        _ => return None,
    };
    // Definitions must be self-contained. In particular a local name cannot
    // disguise an alias to the descriptor or override another definition.
    let v = value(expr, &[])?;
    let expected: Type = match v {
        Value::Path => parse_quote!(&[u8]),
        _ => parse_quote!(u32),
    };
    (available(id) && ty.is_none_or(|t| *t == expected) && constants.insert(name(id), v).is_none())
        .then_some(())
}

fn result(expr: &Expr) -> bool {
    matches!(literal(expr), Some(Lit::Int(_) | Lit::Bool(_)))
        || matches!(expr,Expr::Unary(u) if u.attrs.is_empty() && matches!(u.op,syn::UnOp::Neg(_))
            && matches!(literal(&u.expr),Some(Lit::Int(_))))
}

fn returns(stmt: &Stmt) -> bool {
    matches!(stmt,Stmt::Expr(Expr::Return(r),_) if r.attrs.is_empty() && r.expr.as_deref().is_some_and(result))
}

fn probe(f: &ItemFn, globals: &Constants, edits: &mut Vec<Edit>) -> Option<std::ops::Range<usize>> {
    let function = &f.sig.ident;
    let syn::ReturnType::Type(_, ty) = &f.sig.output else {
        return None;
    };
    if (!integer(ty) && **ty != parse_quote!(bool)) || f.sig != parse_quote!(fn #function()->#ty) {
        return None;
    }
    let [
        prefix @ ..,
        request,
        Stmt::Expr(Expr::If(guard), None),
        close @ Stmt::Expr(Expr::Unsafe(block), _),
        success,
    ] = f.block.stmts.as_slice()
    else {
        return None;
    };
    let mut locals = Constants::new();
    for stmt in prefix {
        define(stmt, &mut locals)?;
    }
    if locals.keys().any(|id| globals.contains_key(id)) {
        return None;
    }
    let scopes = [&locals, globals];
    let id = local(request)?;
    let Stmt::Local(l) = request else { return None };
    let init = l.init.as_ref()?;
    let Expr::Call(call) = &*init.expr else {
        return None;
    };
    let path = call.args.first()?;
    if !available(id)
        || scopes.iter().any(|s| s.contains_key(&name(id)))
        || !l.attrs.is_empty()
        || l.pat != parse_quote!(#id)
        || init.diverge.is_some()
        || !call.attrs.is_empty()
        || *call.func != parse_quote!(linux::open)
        || call.args.len() != 3
        || value(path, &scopes) != Some(Value::Path)
        || value(&call.args[1], &scopes) != Some(Value::Flags)
        || value(&call.args[2], &scopes) != Some(Value::Mode)
        || !guard.attrs.is_empty()
        || guard.else_branch.is_some()
        || *guard.cond != parse_quote!(#id < 0)
        || !matches!(guard.then_branch.stmts.as_slice(),[failure] if returns(failure))
        || (!returns(success) && !matches!(success, Stmt::Expr(e,None) if result(e)))
        || (*close != parse_quote!(unsafe {linux::close(#id as u32)};)
            && *close != parse_quote!(unsafe {linux::close(#id as u32);};)
            && *close != parse_quote!(unsafe {linux::close(#id as u32);}))
    {
        return None;
    }
    let path = path.span().byte_range();
    edits.push((
        MemoryEdit {
            range: request.span().byte_range().start..path.start,
            operation: "linux-open-probe",
        },
        "if !__rr_open(".into(),
    ));
    edits.push((
        MemoryEdit {
            range: path.end..guard.cond.span().byte_range().end,
            operation: "linux-open-check",
        },
        ")".into(),
    ));
    edits.push(edit(close, "linux-close", String::new()));
    Some(block.unsafe_token.span.byte_range())
}

pub(super) fn adapt(source: &str, preview: &str, file: &syn::File) -> Option<Vec<Edit>> {
    if !source.contains("linux")
        || source.contains("__rr_open")
        || crate::crate_target::unix::mentions(preview, false)
        || file.shebang.is_some()
    {
        return None;
    }
    let mut constants = Constants::new();
    let mut names = BTreeSet::new();
    let mut imports = None;
    let mut functions = Vec::new();
    for item in &file.items {
        let id = match item {
            Item::Use(_)
                if imports.is_none()
                    && *item
                        == parse_quote!(
                            use std::os::linux;
                        ) =>
            {
                imports = Some(item);
                continue;
            }
            Item::Const(c) => {
                define(&Stmt::Item(item.clone()), &mut constants)?;
                &c.ident
            }
            Item::Fn(f) => {
                functions.push(f);
                &f.sig.ident
            }
            _ => return None,
        };
        if !available(id) || !names.insert(name(id)) {
            return None;
        }
    }
    if functions.is_empty() {
        return None;
    }
    let mut edits = vec![edit(imports?, "linux-import", String::new())];
    let mut checked = source.to_owned();
    for f in functions {
        let sig = f.sig.span().byte_range();
        let body = f.block.span().byte_range();
        if source.get(sig.clone())? != preview.get(sig.clone())?
            || source.get(body.clone())? != preview.get(body.clone())?
            || source.get(sig.end..body.start)?.contains("ghost")
        {
            return None;
        }
        let token = probe(f, &constants, &mut edits)?;
        checked.replace_range(token, "      ");
    }
    reverse::project(&checked).ok()?;
    Some(edits)
}

#[cfg(test)]
mod tests {
    use crate::{crate_target::memory::prepare, reverse};

    const INPUT: &str = r#"
use std::os::linux;
const OPTIONS: u32 = 256;
#[never_panics]
pub fn inspect() -> i32
    ensures { result ≥ -7 }
{
    let entry = linux::open(&[
        b'x', 47u8, 0xff, 0
    ], OPTIONS, 0);
    if entry < 0 { return -7; }
    unsafe { linux::close(entry as u32); }
    23
}
"#;

    #[test]
    fn keeps_nul_terminated_bytes_and_outcomes_in_place() {
        let source = format!(
            r#"{INPUT}
        const TARGET:&[u8]=b"sub/f\0";
        fn known()->bool {{
            let options:u32=0x100;
            let file=linux::open(TARGET,options,0u32);
            if file<0 {{ return false }}
            unsafe {{ linux::close(file as u32) }};
            return true;
        }}
        fn retry()->u8 {{
            let f=linux::open(b"n\0",0x100u32,0);
            if f<0 {{return 19;}}
            unsafe {{linux::close(f as u32);}};
            24
        }}"#
        );
        let (body, edits) = prepare(&source, false).unwrap();
        assert_eq!(
            edits
                .iter()
                .filter(|e| e.operation == "linux-open-probe")
                .count(),
            3
        );
        assert_eq!(
            edits
                .iter()
                .filter(|e| e.operation == "linux-close")
                .count(),
            3
        );
        assert!(!body.contains("unsafe") && !body.contains("linux::"));
        for fragment in [
            "&[\n        b'x', 47u8, 0xff, 0\n    ]",
            "return -7;",
            "23",
            "TARGET",
            r#"b"n\0""#,
            "return false",
            "return true;",
            "return 19;",
            "24",
        ] {
            let at = source.rfind(fragment).unwrap();
            assert_eq!(&body[at..at + fragment.len()], fragment);
        }
        let projected = reverse::project(&body).unwrap();
        assert_eq!(projected.rust.matches("if !__rr_open(").count(), 3);
        assert!(
            projected
                .rust
                .contains("use ::crabsden_unix::probe as __rr_open;")
        );
        for e in projected.erasures {
            assert!(
                edits
                    .iter()
                    .all(|edit| edit.range.end <= e.start || e.end <= edit.range.start)
            );
        }
        assert!(prepare(&source, true).unwrap().1.is_empty());
    }

    #[test]
    fn rejects_other_syscalls_layouts_guards_and_descriptor_uses() {
        for changed in [
            INPUT.replace("std::os", "vendor::os"),
            INPUT.replace("linux::open", "linux::openat"),
            INPUT.replace("= 256", "= 0x101"),
            INPUT.replace("OPTIONS, 0", "OPTIONS, 1"),
            INPUT.replace("OPTIONS, 0", "OPTIONS | 2, 0"),
            INPUT.replace("0xff, 0", "0xff"),
            INPUT.replace("47u8", "0"),
            INPUT.replace("47u8", "256"),
            INPUT.replace("47u8", "observe()"),
            INPUT.replace("entry < 0", "entry <= 0"),
            INPUT.replace("return -7", "return entry as i32"),
            INPUT.replace("entry as u32", "1u32"),
            INPUT.replace("entry as u32", "entry as u64"),
            INPUT.replace("23", "entry as i32"),
            INPUT.replace("unsafe {", "leak(entry); unsafe {"),
            INPUT.replace("unsafe {", "unsafe { observe();"),
            INPUT.replace("unsafe {", "unsafe { linux::close(entry as u32);"),
            INPUT.replace("let entry", "let OPTIONS=0x100; let entry"),
            INPUT.replace("let entry", "let mut entry"),
            INPUT.replace("entry", "__rr_open"),
            format!("{INPUT}\nfn rogue(){{unsafe {{linux::close(4);}}}}"),
        ] {
            assert_ne!(changed, INPUT);
            assert!(prepare(&changed, false).unwrap().1.is_empty(), "{changed}");
        }
    }
}
