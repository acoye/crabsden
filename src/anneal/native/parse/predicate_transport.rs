//! A closed fragment for a Nat-indexed family of small types. The level
//! lives only in the Rattle signature. The AnTT alias has fixed universes.
use super::{nat_module, proof_binding};
use syn::{
    Ident, LitInt, Token,
    parse::{ParseStream, Parser},
};

mod kw {
    syn::custom_keyword!(level);
    syn::custom_keyword!(logic);
}

// Parse both full erasures. Other admissible Rattle levels (including a
// second parameter or a relative bound) have no translation here.
pub(super) fn levels(decl: &str, bound: &str, input: &str, ghost: Option<&str>) -> bool {
    let parameter = |s: ParseStream| {
        s.parse::<Token![<]>()?;
        s.parse::<kw::level>()?;
        let name = s.parse::<Ident>()?;
        s.parse::<Token![>]>()?;
        Ok(name)
    };
    let constraint = |s: ParseStream| {
        s.parse::<Token![where]>()?;
        let var = s.parse::<Ident>()?;
        s.parse::<Token![>=]>()?;
        let lower = s.parse::<LitInt>()?;
        s.parse::<Token![,]>()?;
        s.parse::<kw::logic>()?;
        Ok((var, lower, s.parse::<Ident>()?))
    };
    let (Ok(name), Ok((var, lower, logic))) =
        (parameter.parse_str(decl), constraint.parse_str(bound))
    else {
        return false;
    };
    proof_binding(&name.to_string())
        && name != input
        && ghost.is_none_or(|family| name != family)
        && var == name
        && logic == name
        && lower.to_string() == "1"
}

// Only an unqualified local function may supply the transfer. The module
// planner must resolve it and check both its source and emitted definition.
pub(super) fn call(
    target: &syn::ItemFn,
    input: &str,
    [level, logic, ghost, guard, post]: [&str; 5],
) -> Option<String> {
    let tokens = super::words(ghost);
    let ["ghost", name, "{", "ℕ", "→", "Type", "0", "}"] = tokens.as_slice() else {
        return None;
    };
    let family = name.strip_suffix(':')?;
    let [syn::Stmt::Expr(syn::Expr::Call(expr), None)] = target.block.stmts.as_slice() else {
        return None;
    };
    let syn::Expr::Path(path) = expr.func.as_ref() else {
        return None;
    };
    let helper = path.path.get_ident()?.to_string();
    (distinct(&[input, family, &helper])
        && syn::parse_str::<Ident>(family).is_ok()
        && target.sig.ident != helper
        && levels(level, logic, input, Some(family))
        && super::words(guard) == ["requires", "{", family, input, "}"]
        && super::words(post) == ["ensures", "{", family, "result", "}"])
    .then_some(helper)
}

fn distinct(names: &[&str]) -> bool {
    names
        .iter()
        .enumerate()
        .all(|(i, name)| proof_binding(name) && !names[..i].contains(name))
}

// AnTT declarations are layout sensitive. Require exactly three complete
// lines at column zero, apart from blank lines and whole-line comments.
pub(super) fn spec(module: &str, alias: &str) -> bool {
    let Some(mut lines) = nat_module(module) else {
        return false;
    };
    let (Some(signature), Some(equation), None) = (lines.next(), lines.next(), lines.next()) else {
        return false;
    };
    let ["abbrev", "pub", name, ":", left, right, ty @ ..] = signature.as_slice() else {
        return false;
    };
    let [head, a, b, "=", family, body @ ..] = equation.as_slice() else {
        return false;
    };
    let (Some(left), Some(family)) = (left.strip_prefix('('), family.strip_prefix('(')) else {
        return false;
    };
    // The signature and equation may use different local names. Only the
    // equation binds the arguments of the two predicate applications.
    *name == alias
        && *head == alias
        && distinct(&[alias, left, right])
        && distinct(&[alias, a, b, family])
        && ty == [":", "ℕ)", "→", "Type", "1"]
        && body
            == [
                ":", "ℕ", "→", "Type", "0)", "→", family, *a, "→", family, *b,
            ]
}

#[cfg(test)]
mod tests {
    use super::super::{Contract, select};

    const SOURCE: &str = "#[total] pub fn carry<level height>(point: u8) -> u8
        where height >= 1, logic height
        ensures { specs.Transfer point result }
        { point }";
    const MODULE: &str = "-- A synthetic property of two naturals
from Prim.Native.Nat use ℕ

abbrev pub Transfer : (first last : ℕ) → Type 1
Transfer start end = (F : ℕ → Type 0) → F start → F end";

    #[test]
    fn resolves_the_selected_binders_independently_of_neighbors() {
        let neighbor = "#[total] fn other<level k>(t: u8) -> u8 where k >= 1, logic k
            ghost color: { ℕ → Type 0 } requires { color t } ensures { color result }
            { carry(t) }";
        assert_eq!(
            select(
                &format!("//! μ\n{SOURCE}\n{neighbor}"),
                Some(MODULE),
                "carry"
            ),
            Ok(Contract::PredicateTransport)
        );
        let rename = |s: &str| s.replace("Transfer", "Move");
        let change = rename(SOURCE)
            .replace("height", "lvl")
            .replace("point", "byte");
        let module = rename(MODULE).replace("F", "Property");
        assert_eq!(
            select(&change, Some(&module), "carry"),
            Ok(Contract::PredicateTransport)
        );
        assert!(select(SOURCE, None, "carry").is_err());
    }

    #[test]
    fn requires_exact_ghost_family_level_precondition_and_call() {
        let caller = "#[total] fn relay<level tier>(t: u8) -> u8 where tier >= 1, logic tier
            ghost color: { ℕ → Type 0 } requires { color t } ensures { color result }
            { carry(t) }";
        let parse = |s: &str| select(&format!("{SOURCE}\n{s}"), Some(MODULE), "relay");
        assert_eq!(parse(caller), Ok(Contract::PredicateCall("carry".into())));
        for source in [
            caller.replace("#[total]", ""),
            caller.replace(">= 1", ">= 0"),
            caller.replace("logic tier", "logic other"),
            caller.replace("color", "tier"),
            caller.replace("color", "t"),
            caller.replace("color", "result"),
            caller.replace("color", "specs"),
            caller.replace("color", "Type"),
            caller.replace("ℕ", "Bool"),
            caller.replace("Type 0", "Type 1"),
            caller.replace("ghost", "ghost data: { ℕ } ghost"),
            caller.replace("requires { color t }", ""),
            caller.replace("requires", "requires { True } requires"),
            caller.replace("color t }", "color result }"),
            caller.replace("color result", "color t"),
            caller.replace("color result", "other result"),
            caller.replace("color result", "color result × True"),
            caller.replace("carry(t)", "t"),
            caller.replace("carry(t)", "relay(t)"),
            caller.replace("carry(t)", "carry(0)"),
            caller.replace("carry(t)", "carry(t + 0)"),
            caller.replace("carry(t)", "self::carry(t)"),
            caller.replace("carry(t)", "let t = 0; carry(t)"),
            caller.replace("carry(t)", "carry(t); t"),
            caller.replace("-> u8", "-> u16"),
            caller.replace("t: u8", "mut t: u8"),
        ] {
            assert!(parse(&source).is_err(), "{source}");
        }
    }

    #[test]
    fn rejects_other_levels_preconditions_operands_and_executables() {
        for source in [
            SOURCE.replace("#[total]", ""),
            SOURCE.replace("#[total]", "#![total(derives)]"),
            SOURCE.replace("level height", "level height, level spare"),
            SOURCE.replace("where height >= 1, ", ""),
            SOURCE.replace("where height >= 1, logic height", ""),
            SOURCE.replace(">= 1", ">= 0"),
            SOURCE.replace(">= 1", ">= 2"),
            SOURCE.replace(">= 1", ">= 01"),
            SOURCE.replace("logic height", "logic spare"),
            SOURCE.replace("height", "point"),
            SOURCE.replace("height", "specs"),
            SOURCE.replace("height", "Type"),
            SOURCE.replace("height", "abbrev"),
            SOURCE.replace("point", "Type"),
            SOURCE.replace("ensures", "requires { True } ensures"),
            SOURCE.replace("ensures", "ghost data: { ℕ } ensures"),
            SOURCE.replace("ensures", "ensures { True } ensures"),
            SOURCE.replace("ensures", "total_if { True } ensures"),
            SOURCE.replace("ensures", "panics_only_if { False } ensures"),
            SOURCE.replace("specs.Transfer", "specs.Relay"),
            SOURCE.replace("specs.Transfer", "foreign.Transfer"),
            SOURCE.replace("point result", "result point"),
            SOURCE.replace("point result", "point point"),
            SOURCE.replace("point result", "point result → False"),
            SOURCE.replace("point: u8", "mut point: u8"),
            SOURCE.replace("point: u8", "point: u8, extra: u8"),
            SOURCE.replace("-> u8", "-> u16"),
            SOURCE.replace("{ point }", "{ 0 }"),
            SOURCE.replace("{ point }", "{ point + 0 }"),
            SOURCE.replace("{ point }", "{ let point = 0; point }"),
        ] {
            assert!(select(&source, Some(MODULE), "carry").is_err(), "{source}");
        }
    }

    #[test]
    fn rejects_incomplete_shadowing_or_reversed_definitions() {
        for module in [
            MODULE.replace("Prim.Native.Nat", "other.Nat"),
            MODULE.replace("abbrev pub", "postulate"),
            MODULE.replace("first last", "first first"),
            MODULE.replace("Type 1", "Type 0"),
            MODULE.replace("Type 0", "Type 1"),
            MODULE.replace("ℕ → Type", "Bool → Type"),
            MODULE.replace("Transfer start", "Else start"),
            MODULE.replace("start", "end"),
            MODULE.replace("F", "start"),
            MODULE.replace("F", "Type"),
            MODULE.replace("F", "Transfer"),
            MODULE.replace("F start → F end", "F end → F start"),
            MODULE.replace("F end", "F start"),
            MODULE.replace("F end", "G end"),
            MODULE.replace("Transfer start", " Transfer start"),
            MODULE.replace("Transfer start", "-- Transfer start"),
            format!("-- ignored\rpostulate hidden : False\n{MODULE}"),
            format!("{MODULE}\npostulate extra : False"),
            format!("{MODULE}\n{MODULE}"),
        ] {
            assert!(select(SOURCE, Some(&module), "carry").is_err(), "{module}");
        }
    }
}
