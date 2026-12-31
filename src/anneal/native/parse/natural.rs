//! One logical natural and equality or strict upper bounds. Only ordinary local calls
//! are admitted. No term from an auxiliary proof file becomes an assumption.
use super::{BTreeMap, Contract, binding, direct, inputs, proof_binding, words};
use syn::{Expr, Ident, ItemFn, Pat, Stmt, parse_quote, spanned::Spanned};

#[derive(Debug, PartialEq)]
pub(in super::super) enum Natural {
    Copy,
    Call {
        leaf: String,
        delta: u16,
    },
    Relay {
        leaf: String,
        delta: u16,
    },
    Literal {
        relay: String,
        leaf: String,
        value: u8,
        upper: u16,
    },
}

fn number(text: &str) -> Option<u16> {
    let n = text.parse::<u16>().ok()?;
    (n > 0 && n.to_string() == text).then_some(n)
}

fn guarded(input: &str, ghost: &str, guard: &str, relation: &str) -> Option<String> {
    let declaration = words(ghost);
    let ["ghost", name, "{", "ℕ", "}"] = declaration.as_slice() else {
        return None;
    };
    let name = name.strip_suffix(':')?;
    (proof_binding(name)
        && name != input
        && syn::parse_str::<Ident>(name).is_ok()
        && words(guard) == ["requires", "{", input, relation, name, "}"])
    .then(|| name.to_owned())
}

pub(super) fn parse(
    originals: &BTreeMap<String, &ItemFn>,
    source: &str,
    clauses: &[crate::Erasure],
    f: &ItemFn,
    total: bool,
) -> Option<Contract> {
    let (post, prior) = clauses.split_last()?;
    if post.kind != "ensures"
        || clauses[0].start < f.sig.output.span().byte_range().end
        || post.end > f.block.brace_token.span.open().byte_range().start
        || clauses.windows(2).any(|p| p[0].end > p[1].start)
    {
        return None;
    }
    let text = |e: &crate::Erasure| &source[e.start..e.end];
    let tokens = words(text(post));
    if f.sig.output == parse_quote!(-> usize) {
        let names = super::typed_inputs(f, total, false, "usize").ok()?;
        let ([input], [ghost, guard]) = (names.as_slice(), prior) else {
            return None;
        };
        let name = guarded(input, text(ghost), text(guard), "≡")?;
        return (ghost.kind == "ghost"
            && guard.kind == "requires"
            && tokens == ["ensures", "{", "result", "≡", &name, "}"])
        .then_some(Contract::GhostEquality);
    }
    if f.sig.output != parse_quote!(-> u8) {
        return None;
    }
    let ["ensures", "{", "result", "<", rhs @ .., "}"] = tokens.as_slice() else {
        return None;
    };
    let names = inputs(f, total, false).ok()?;
    match (prior, names.as_slice(), rhs) {
        ([ghost, guard], [input], _) if ghost.kind == "ghost" && guard.kind == "requires" => {
            let name = guarded(input, text(ghost), text(guard), "<")?;
            match rhs {
                [bound] if *bound == name => Some(Natural::Copy),
                [bound, "+", n] if *bound == name => {
                    let leaf = direct(f)?.to_string();
                    (leaf != name).then_some(Natural::Relay {
                        leaf,
                        delta: number(n)?,
                    })
                }
                _ => None,
            }
        }
        ([], [input], [name, "+", n]) if *name == input => Some(Natural::Call {
            leaf: direct(f)?.to_string(),
            delta: number(n)?,
        }),
        ([], [], [n]) => {
            let relay = direct(f)?;
            let helper = originals.get(&relay.to_string())?;
            let Stmt::Expr(Expr::Call(call), None) = f.block.stmts.last()? else {
                return None;
            };
            let Expr::Lit(arg) = call.args.first()? else {
                return None;
            };
            let syn::Lit::Int(lit) = &arg.lit else {
                return None;
            };
            let value = lit.base10_parse::<u8>().ok()?;
            let upper = number(n)?;
            (upper > u16::from(value) + 1).then_some(Natural::Literal {
                relay: relay.to_string(),
                leaf: direct(helper)?.to_string(),
                value,
                upper,
            })
        }
        _ => None,
    }
    .map(Contract::Natural)
}

impl Natural {
    pub(in super::super) fn matches(&self, f: &ItemFn, args: &[&Ident]) -> bool {
        if f.sig.output != parse_quote!(-> u8) {
            return false;
        }
        let expected: syn::Block = match (self, args) {
            (Self::Literal { value, relay, .. }, []) => {
                let Ok(relay) = syn::parse_str::<Ident>(relay) else {
                    return false;
                };
                let literal = proc_macro2::Literal::u8_unsuffixed(*value);
                parse_quote!({ #relay(#literal) })
            }
            (_, [x]) if f.sig.inputs[0] == parse_quote!(#x: u8) => match self {
                Self::Copy => parse_quote!({ #x }),
                Self::Call { leaf, .. } | Self::Relay { leaf, .. } => {
                    let Ok(leaf) = syn::parse_str::<Ident>(leaf) else {
                        return false;
                    };
                    if leaf == **x {
                        return false;
                    }
                    if matches!(self, Self::Call { .. }) {
                        parse_quote!({ #leaf(#x) })
                    } else {
                        let Some(Stmt::Local(local)) = f.block.stmts.first() else {
                            return false;
                        };
                        let Pat::Ident(p) = &local.pat else {
                            return false;
                        };
                        let v = &p.ident;
                        if v == *x || *v == leaf || !binding(&v.to_string()) {
                            return false;
                        }
                        parse_quote!({ let #v = #leaf(#x); #leaf(#v) })
                    }
                }
                _ => return false,
            },
            _ => return false,
        };
        *f.block == expected
    }

    // A literal calls a relay at value + 1. Its postcondition must agree
    // exactly with that relay's increment. Check every reachable definition
    // even for single selection and stop at the required identity body.
    pub(super) fn check(
        &self,
        lookup: impl Fn(&str) -> Result<Contract, String>,
    ) -> Result<(), String> {
        let leaf = match self {
            Self::Copy => return Ok(()),
            Self::Call { leaf, .. } | Self::Relay { leaf, .. } => leaf,
            Self::Literal {
                relay,
                leaf,
                value,
                upper,
            } => {
                let expected = Self::Relay {
                    leaf: leaf.clone(),
                    delta: upper - u16::from(*value) - 1,
                };
                if lookup(relay)? != Contract::Natural(expected) {
                    return Err("expected matching natural-bound relay".into());
                }
                leaf
            }
        };
        if lookup(leaf)? != Contract::Natural(Self::Copy) {
            return Err("expected a guarded natural-bound identity helper".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::select;

    const COPY: &str = "#[total] fn pass(key: u8) -> u8
        ghost ceiling: { ℕ } requires { key < ceiling } ensures { result < ceiling } { key }";

    #[test]
    fn equality_binds_one_logical_natural_to_an_unmodified_unsigned_word() {
        let eq = "#[total] fn index(slot: usize) -> usize
            ghost position: { ℕ } requires { slot ≡ position } ensures { result ≡ position } { slot }";
        assert_eq!(
            select(eq, None, "index"),
            Ok(super::Contract::GhostEquality)
        );
        for invalid in [
            eq.replace("#[total]", "#[partial]"),
            eq.replace("#[total]", ""),
            eq.replace("slot: usize", "slot: u64"),
            eq.replace("-> usize", "-> u64"),
            eq.replace("usize", "isize"),
            eq.replace("slot: usize", "mut slot: usize"),
            format!("struct usize; {eq}"),
            eq.replace("slot", "usize"),
            eq.replace("position", "usize"),
            eq.replace("position", "slot"),
            eq.replace("position", "result"),
            eq.replace("position", "r#size"),
            eq.replace("ℕ", "usize"),
            eq.replace("requires", "ghost secondary: { ℕ } requires"),
            eq.replace("requires { slot ≡ position }", ""),
            eq.replace("slot ≡ position", "slot ≡ slot"),
            eq.replace("slot ≡ position", "slot < position"),
            eq.replace("slot ≡ position", "slot ≡ position × ⊥"),
            eq.replace("result ≡ position", "result ≡ slot"),
            eq.replace("result ≡ position", "result ≡ position + 1"),
            eq.replace("result ≡ position", "result ≤ position"),
            eq.replace("{ slot }", "{ 0 }"),
            eq.replace("{ slot }", "{ let slot = 1; slot }"),
        ] {
            assert!(select(&invalid, None, "index").is_err(), "{invalid}");
        }
    }

    #[test]
    fn rejects_spoofed_binders_incomplete_guards_and_extra_clauses() {
        assert!(select(COPY, None, "pass").is_ok());
        for s in [
            COPY.replace("#[total]", ""),
            COPY.replace("ℕ", "u8"),
            COPY.replace("ℕ", "ℕ → ℕ"),
            COPY.replace("ceiling", "key"),
            COPY.replace("ceiling", "result"),
            COPY.replace("ceiling", "Type"),
            COPY.replace("ceiling", "abbrev"),
            COPY.replace("key", "Type"),
            COPY.replace("key", "abbrev"),
            COPY.replace("ceiling", "r#cap"),
            COPY.replace("requires", "ghost g: { ℕ } requires"),
            COPY.replace("requires", "requires named"),
            COPY.replace("requires", "total_if { True } requires"),
            COPY.replace("requires { key < ceiling }", ""),
            COPY.replace("key <", "point <"),
            COPY.replace("key <", "key ≤"),
            COPY.replace("key < ceiling", "ceiling < key"),
            COPY.replace("key < ceiling", "key < ceiling × True"),
            COPY.replace("result < ceiling", "result < key"),
            COPY.replace("result < ceiling", "result ≤ ceiling"),
            COPY.replace("result < ceiling", "result < ceiling + 1"),
            COPY.replace("result < ceiling", "result < ceiling × True"),
            COPY.replace("result < ceiling", "result < ceiling\t"),
            COPY.replace("key: u8", "mut key: u8"),
            COPY.replace("-> u8", "-> u16"),
            COPY.replace("{ key }", "{ 0 }"),
            COPY.replace("{ key }", "{ key + 0 }"),
        ] {
            assert!(select(&s, None, "pass").is_err(), "{s}");
        }
    }

    #[test]
    fn relay_binds_the_first_result_and_consumes_it_in_the_second_call() {
        let relay = COPY
            .replace("result < ceiling", "result < ceiling + 9")
            .replace("{ key }", "{ let temp = echo(key); echo(temp) }");
        assert!(select(&relay, None, "pass").is_ok());
        for s in [
            relay.replace("temp", "key"),
            relay.replace("echo(temp)", "pass(temp)"),
            relay.replace("echo(temp)", "echo(key)"),
            relay.replace("echo(key)", "echo(9)"),
            relay.replace("echo(key)", "other(key)"),
            relay.replace("echo(", "crate::echo("),
            relay.replace("let temp", "let mut temp"),
            relay.replace("+ 9", "+ 09"),
            relay.replace("+ 9", "+ 0"),
            relay.replace("+ 9", "+ 65536"),
            relay.replace("+ 9", "+ 9 + 1"),
            relay.replace("echo(temp)", "echo(temp); temp"),
        ] {
            assert!(select(&s, None, "pass").is_err(), "{s}");
        }
    }
}
