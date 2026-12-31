//! A private descriptor conversion may stay a borrow if every use feeds
//! exactly a supported stream operation. Do not feed another owner's raw
//! descriptor to the socket registry. rustc checks the borrow's lifetime.
use crate::{
    Diagnostic, Result,
    forward::{self, name},
};
mod rules;
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    Expr, FnArg, Item, ItemFn, Pat, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

pub(crate) const OBLIGATION: &str = "The borrowed TCP adapter retains TcpStream ownership and lifetime. Review the selected socket levels, option lengths and error handling. Only linger is portable to macOS. Linux TCP options and thread names require x86-64 Linux, and retransmission timers depend on kernel support. TCP_INFO and TIOCOUTQ require an established stream, SO_COOKIE and kernel socket diagnostics. Permission, lookup and timeout errors can differ from direct system calls. No syscall trace or proof transfers.";

fn helper(f: &ItemFn) -> Option<&syn::Ident> {
    let id = &f.sig.ident;
    let FnArg::Typed(first) = f.sig.inputs.first()? else {
        return None;
    };
    let Pat::Ident(binding) = &*first.pat else {
        return None;
    };
    let arg = &binding.ident;
    (*f == parse_quote! {
        fn #id(#arg: &TcpStream) -> u32 {
            u32::try_from(#arg.as_raw_fd()).unwrap_or(u32::MAX)
        }
    } || *f
        == parse_quote! {
            fn #id(#arg: &TcpStream) -> u32 {
                #arg.as_raw_fd() as u32
            }
        })
    .then_some(arg)
}

fn plain(expr: &Expr) -> Option<String> {
    let Expr::Path(p) = expr else { return None };
    if !p.attrs.is_empty() || p.qself.is_some() {
        return None;
    }
    Some(name(p.path.get_ident()?))
}

struct Flow {
    helper: String,
    bindings: BTreeSet<String>,
    aliases: BTreeSet<String>,
    calls: usize,
    invalid: bool,
    rules: BTreeMap<String, rules::Rule>,
    depth: usize,
    budget: usize,
    guards: Vec<(std::ops::Range<usize>, String)>,
    linux: bool,
}
impl Flow {
    fn origin(&mut self, expr: &Expr) -> bool {
        if let Expr::Call(c) = expr
            && c.attrs.is_empty()
            && c.args.len() == 1
            && plain(&c.func).as_ref() == Some(&self.helper)
        {
            self.visit_expr(&c.args[0]);
            return true;
        }
        false
    }
}

impl<'ast> Visit<'ast> for Flow {
    fn visit_ident(&mut self, id: &syn::Ident) {
        let s = name(id);
        self.invalid |=
            s == self.helper || self.aliases.contains(&s) || s == "linux" || super::raw_handle(id);
    }
    fn visit_item(&mut self, _: &Item) {
        self.invalid = true
    }
    fn visit_pat_ident(&mut self, p: &syn::PatIdent) {
        self.invalid |= !self.bindings.insert(name(&p.ident));
        visit::visit_pat_ident(self, p);
    }
    fn visit_local(&mut self, l: &syn::Local) {
        if l.attrs.is_empty()
            && let Pat::Ident(p) = &l.pat
            && p.attrs.is_empty()
            && p.by_ref.is_none()
            && p.mutability.is_none()
            && p.subpat.is_none()
            && let Some(init) = &l.init
            && init.diverge.is_none()
            && self.origin(&init.expr)
        {
            self.visit_pat_ident(p);
            self.aliases.insert(name(&p.ident));
        } else {
            visit::visit_local(self, l);
        }
    }
    fn visit_macro(&mut self, m: &syn::Macro) {
        if self.depth >= 12 {
            self.invalid = true;
            return;
        }
        let id = m.path.get_ident().map(name);
        if let Some(rule) = id.as_ref().and_then(|k| self.rules.get(k)) {
            let Some(expr) = rule
                .apply(m, &mut self.budget)
                .and_then(|tokens| syn::parse2::<syn::ExprBlock>(tokens).ok())
            else {
                self.invalid = true;
                return;
            };
            // The local bindings introduced by this block are hygienic.
            // Protect all live descriptor aliases against shadowing.
            let aliases = self.aliases.clone();
            let outer = std::mem::replace(&mut self.bindings, aliases.clone());
            self.depth += 1;
            self.visit_expr_block(&expr);
            self.depth -= 1;
            self.bindings = outer;
            self.aliases = aliases;
            return;
        }
        if matches!(
            id.as_deref(),
            Some("println" | "print" | "eprintln" | "eprint" | "format")
        ) {
            let Ok(Some(format)) = forward::validate::format_arguments(m) else {
                self.invalid = true;
                return;
            };
            self.invalid |= format
                .captures
                .iter()
                .any(|key| self.aliases.contains(key) || key == &self.helper);
            self.depth += 1;
            for expr in format.expressions {
                self.visit_expr(&expr);
            }
            self.depth -= 1;
            return;
        }
        // No other macro may disguise an escaping descriptor.
        // Identifiers inside arbitrary tokens could hide an escaping borrow.
        let mut pending = vec![m.tokens.clone()];
        while let Some(stream) = pending.pop() {
            for t in stream {
                match t {
                    proc_macro2::TokenTree::Group(g) => pending.push(g.stream()),
                    proc_macro2::TokenTree::Ident(id) => self.visit_ident(&id),
                    // A format string can implicitly capture the value
                    // without an identifier token, including via escapes.
                    proc_macro2::TokenTree::Literal(_) if !self.aliases.is_empty() => {
                        self.invalid = true
                    }
                    _ => (),
                }
            }
        }
        self.visit_path(&m.path);
    }
    fn visit_expr_binary(&mut self, expr: &syn::ExprBinary) {
        if self.depth == 0
            && expr.attrs.is_empty()
            && matches!(expr.op, syn::BinOp::Le(_))
            && let Some(alias) = plain(&expr.left)
            && self.aliases.contains(&alias)
            && let Expr::Lit(n) = &*expr.right
            && let syn::Lit::Int(limit) = &n.lit
            && n.attrs.is_empty()
            && limit.suffix().is_empty()
            && limit.base10_parse::<u32>().ok() == Some(i32::MAX as u32)
        {
            // Preserve the signed descriptor test without releasing ownership.
            let original = quote::ToTokens::to_token_stream(&expr.left);
            self.guards.push((
                expr.left.span().byte_range(),
                format!("(::std::os::fd::AsRawFd::as_raw_fd({original}) as u32)"),
            ));
            return;
        }
        visit::visit_expr_binary(self, expr);
    }
    fn visit_expr_call(&mut self, c: &syn::ExprCall) {
        if c.attrs.is_empty()
            && let Expr::Path(p) = &*c.func
            && let Some(segment) = p.path.segments.last()
        {
            let op = &segment.ident;
            if *c.func == parse_quote!(linux::#op) {
                let op = name(op);
                if matches!(op.as_str(), "prctl_set_name" | "prctl_get_name") {
                    self.linux = true;
                    for arg in &c.args {
                        self.visit_expr(arg)
                    }
                    return;
                }
                let tcp = op
                    .strip_prefix("getsockopt_")
                    .or_else(|| op.strip_prefix("setsockopt_"));
                let signature =
                    match op.as_str() {
                        "getsockopt_tcp_info" => c.args.len() == 5
                            && c.args.iter().skip(3).all(
                                |arg| matches!(arg,Expr::Reference(r) if r.mutability.is_some()),
                            ),
                        "ioctl_tiocoutq" => {
                            c.args.len() == 3
                                && matches!(&c.args[2],Expr::Reference(r) if r.mutability.is_some())
                        }
                        _ => {
                            (matches!(
                                tcp,
                                Some("quickack" | "user_timeout" | "rto_max_ms" | "rto_min_us")
                            ) || op == "setsockopt_linger")
                                && c.args.len() == 5
                        }
                    };
                if signature
                    && (self.origin(&c.args[0])
                        || plain(&c.args[0]).is_some_and(|s| self.aliases.contains(&s)))
                {
                    self.calls += 1;
                    self.linux |= op != "setsockopt_linger";
                    for arg in c.args.iter().skip(1) {
                        self.visit_expr(arg)
                    }
                    return;
                }
            }
        }
        visit::visit_expr_call(self, c);
    }
}

#[cfg(test)]
fn adapt(source: &mut String) -> Result<usize> {
    project(source, &mut false)
}

pub(crate) fn project(source: &mut String, linux: &mut bool) -> Result<usize> {
    if !source.contains("as_raw_fd") || !source.contains("linux") {
        return Ok(0);
    }
    let file = forward::parse(source)?;
    let mut import = None;
    let mut raw = None;
    let mut stream = false;
    let mut converter = None;
    let mut names = BTreeSet::new();
    let mut rules = BTreeMap::new();
    let mut functions = Vec::new();
    let mut budget = 32_768;
    for item in &file.items {
        if forward::defined_names(item)
            .into_iter()
            .any(|id| matches!(id.as_str(), "std" | "u32") || !names.insert(id))
        {
            return Ok(0);
        }
        match item {
            Item::Use(_)
                if *item
                    == parse_quote!(
                        use std::os::linux;
                    ) =>
            {
                import = Some(item)
            }
            Item::Use(_)
                if *item
                    == parse_quote!(
                        use std::os::fd::AsRawFd;
                    ) =>
            {
                raw = Some(item)
            }
            Item::Use(_)
                if *item
                    == parse_quote!(
                        use std::net::TcpStream;
                    )
                    || *item
                        == parse_quote!(
                            use std::net::{TcpListener, TcpStream};
                        ) =>
            {
                stream = true
            }
            Item::Use(_)
                if *item
                    == parse_quote!(
                        use std::io::{self, Read, Write};
                    ) => {}
            Item::Const(c)
                if c.attrs.is_empty()
                    && *c.ty == parse_quote!(u32)
                    && matches!(*c.expr, Expr::Lit(_)) => {}
            Item::Fn(f)
                if f.attrs.iter().all(|a| a.path().is_ident("doc"))
                    && f.sig.generics == Default::default() =>
            {
                if let Some(arg) = helper(f)
                    && converter.replace((f, arg)).is_some()
                {
                    return Ok(0);
                }
            }
            Item::Macro(definition) if definition.ident.is_some() => {
                let Some((id, rule)) = rules::Rule::definition(definition) else {
                    return Ok(0);
                };
                if rules.insert(id, rule).is_some() {
                    return Ok(0);
                }
            }
            Item::Macro(call) if call.attrs.is_empty() => {
                let Some(function) = call
                    .mac
                    .path
                    .get_ident()
                    .and_then(|id| rules.get(&name(id)))
                    .and_then(|rule| rule.apply(&call.mac, &mut budget))
                    .and_then(|tokens| syn::parse2::<ItemFn>(tokens).ok())
                else {
                    return Ok(0);
                };
                let id = name(&function.sig.ident);
                if !function.attrs.is_empty()
                    || function.sig.generics != Default::default()
                    || matches!(id.as_str(), "std" | "linux" | "u32")
                    || !names.insert(id)
                {
                    return Ok(0);
                }
                functions.push(function);
            }
            _ => return Ok(0),
        }
    }
    let (Some(import), Some(raw), true, Some((function, arg))) = (import, raw, stream, converter)
    else {
        return Ok(0);
    };
    let mut flow = Flow {
        helper: name(&function.sig.ident),
        bindings: BTreeSet::new(),
        aliases: BTreeSet::new(),
        calls: 0,
        invalid: false,
        rules,
        depth: 0,
        budget,
        guards: Vec::new(),
        linux: false,
    };
    for item in &file.items {
        if let Item::Fn(f) = item
            && f != function
        {
            flow.bindings.clear();
            flow.aliases.clear();
            flow.visit_item_fn(f);
        }
    }
    for generated in &functions {
        flow.bindings.clear();
        flow.aliases.clear();
        flow.depth = 1;
        flow.visit_item_fn(generated);
    }
    if flow.invalid || flow.calls == 0 {
        return Err(Diagnostic::new(
            "linux-socket",
            "a borrowed TCP descriptor must have an unshadowed private origin and feed only supported socket options",
        ));
    }
    let mut edits = vec![
        (raw.span().byte_range(), String::new()),
        (
            import.span().byte_range(),
            "use ::crabsden_unix as linux;".into(),
        ),
        (
            function.sig.output.span().byte_range(),
            "-> &TcpStream".into(),
        ),
        (function.block.span().byte_range(), format!("{{ {arg} }}")),
    ];
    edits.extend(flow.guards);
    edits.sort_by_key(|(r, _)| r.start);
    for (range, text) in edits.into_iter().rev() {
        source.replace_range(range, &text)
    }
    *linux = flow.linux;
    Ok(flow.calls)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SOURCE: &str = r#"
use std::net::TcpStream;
use std::os::linux;
use std::os::fd::AsRawFd;
fn token(channel:&TcpStream)->u32 {
    u32::try_from(channel.as_raw_fd()).unwrap_or(u32::MAX)
}
fn update(socket:&TcpStream)->isize {
    let descriptor=token(socket);
    linux::setsockopt_user_timeout(descriptor,6,18,Some(&[17,0,0,0]),4)
}
fn main(){}
"#;
    #[test]
    fn direct_and_immutable_stream_origins_bind_only_the_supported_apis() {
        let mut cast = SOURCE.replace(
            "u32::try_from(channel.as_raw_fd()).unwrap_or(u32::MAX)",
            "channel.as_raw_fd() as u32",
        );
        assert_eq!(adapt(&mut cast).unwrap(), 1);
        let mut source = SOURCE.replace(
            "fn main(){}",
            r#"
            fn get(s:&TcpStream)->isize {
                let mut data=[0;128];
                linux::getsockopt_quickack(token(s),6,12,&mut data,&mut [128,0,0,0])
            }
            fn thread()->isize {
                linux::prctl_set_name(15,b"worker\0")
            }
            fn main(){}
        "#,
        );
        assert_eq!(adapt(&mut source).unwrap(), 2);
        assert!(source.contains("-> &TcpStream"));
        assert!(!source.contains("as_raw_fd"));
        assert!(source.contains("linux::getsockopt_quickack(token(s)"));
        assert!(source.contains("linux::setsockopt_user_timeout(descriptor"));
        assert!(source.contains("use ::crabsden_unix as linux;"));
        syn::parse_file(&source).unwrap();
    }
    #[test]
    fn inspect_nested_item_and_expression_macros_without_replacing_rust_hygiene() {
        let input = SOURCE.replace(
            "fn main(){}",
            r#"
            macro_rules! read_option {
                ($fd:expr,$method:ident,$key:expr) => {{
                    let mut area=[0;128];
                    linux::$method($fd,6,$key,&mut area,&mut [128,0,0,0])
                }};
            }
            macro_rules! build {
                ($name:ident,$getter:ident) => {
                    fn $name(s: &TcpStream) {
                        let fd = token(s);
                        let count = read_option!(fd,$getter,12);
                        println!("{count} {}",read_option!(fd,$getter,12));
                    }
                };
            }
            build!(read_ack,getsockopt_quickack);
            fn main() {}
        "#,
        );
        let mut projected = input.clone();
        let mut linux = false;
        assert_eq!(project(&mut projected, &mut linux).unwrap(), 3);
        assert!(linux && projected.contains("build!(read_ack,getsockopt_quickack)"));
        for mut bad in [
            input.replace("{count}", "{fd:?}"),
            input.replace("getsockopt_quickack", "close"),
            input.replace("let mut area", "let fd=4; let mut area"),
            input.replace("let mut area", "leak($fd); let mut area"),
            input.replace("fd,$getter,12", "fd+1,$getter,12"),
            input.replace("$method:ident", "$method:tt"),
            input.replace(
                "linux::$method($fd,6,$key,&mut area,&mut [128,0,0,0])",
                "read_option!($fd,$method,$key)",
            ),
        ] {
            let original = bad.clone();
            assert_ne!(original, input);
            assert!(matches!(adapt(&mut bad), Err(_) | Ok(0)));
            assert_eq!(original, bad);
        }
    }

    #[test]
    fn signed_range_guard_is_the_only_supported_descriptor_comparison() {
        let input = SOURCE.replace(
            "fn main(){}",
            r#"
            fn sample(s: &TcpStream)->bool {
                let id = token(s);
                let mut bytes=[0;512];
                let mut size=512u32.to_le_bytes();
                let info=linux::getsockopt_tcp_info(id,6,11,&mut bytes,&mut size);
                id<=2147483647 && linux::ioctl_tiocoutq(id,0x5411,&mut [0;4])==info
            }
            fn main() {}
        "#,
        );
        let mut projected = input.clone();
        assert_eq!(adapt(&mut projected).unwrap(), 3);
        assert!(projected.contains("AsRawFd::as_raw_fd(id) as u32"));
        for mut bad in [
            input.replace("2147483647", "99"),
            input.replace("id<=", "id=="),
            input.replace("&mut size", "&size"),
            input.replace("tiocoutq(id", "tiocoutq(7"),
            input.replace("let info=", r#"println!("{id:>4}"); let info="#),
        ] {
            let original = bad.clone();
            assert!(adapt(&mut bad).is_err());
            assert_eq!(bad, original);
        }
    }

    #[test]
    fn unsupported_stream_flows_and_opaque_scopes_never_change_source() {
        for changed in [
            SOURCE.replace("std::net", "other::net"),
            SOURCE.replace("use std::os::linux", "use other::linux"),
            SOURCE.replace("fn token", "pub fn token"),
            SOURCE.replace("channel.as_raw_fd()", "channel.as_raw_fd()+1"),
            SOURCE.replace("u32::MAX", "42"),
            SOURCE.replace("let descriptor", "let mut descriptor"),
            SOURCE.replace("let descriptor", "let token=|_| 9; let descriptor"),
            SOURCE.replace("let descriptor", "let descriptor=0; let descriptor"),
            SOURCE.replace("let descriptor", "let other=token; let descriptor"),
            SOURCE.replace(
                "let descriptor",
                "let value=socket.as_raw_fd(); let descriptor",
            ),
            SOURCE.replace(
                "let descriptor",
                "let x=linux::prctl_get_name; let descriptor",
            ),
            SOURCE.replace("linux::setsockopt", "emit(descriptor); linux::setsockopt"),
            SOURCE.replace(
                "linux::setsockopt",
                "let info=std::mem::size_of_val(&descriptor); linux::setsockopt",
            ),
            SOURCE.replace(
                "linux::setsockopt",
                r#"println!("{descriptor:?}"); linux::setsockopt"#,
            ),
            SOURCE.replace(
                "linux::setsockopt",
                "let mut descriptor=17; linux::setsockopt",
            ),
            SOURCE.replace("descriptor,6", "73,6"),
            SOURCE.replace("descriptor,6", "descriptor+1,6"),
            SOURCE.replace("descriptor,6", "socket,6"),
            SOURCE.replace("setsockopt_user_timeout", "getsockopt_tcp_info"),
            SOURCE.replace("setsockopt_user_timeout", "ioctl_tiocoutq"),
            SOURCE.replace("setsockopt_user_timeout", "close"),
            SOURCE.replace("setsockopt_user_timeout", "write"),
            SOURCE.replace("fn main", "mod std {} fn main"),
            SOURCE.replace("fn main", "use local::*; fn main"),
            SOURCE.replace("fn main", "fn other(){ use other::linux; } fn main"),
            SOURCE.replace("fn main", "macro_rules! hidden {()=>{token}} fn main"),
        ] {
            assert_ne!(changed, SOURCE);
            let mut s = changed.clone();
            assert!(matches!(adapt(&mut s), Ok(0) | Err(_)), "{s}");
            assert_eq!(s, changed);
        }
    }
}
