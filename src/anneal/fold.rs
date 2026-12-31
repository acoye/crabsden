//! Recognize bounded positional folds and propose loop evidence at each prefix.

use syn::{BinOp, Expr, ItemFn, Lit, Stmt};

use super::{path_type, reject, safe_identifier};
use crate::Result;

fn variable(expression: &Expr) -> Option<String> {
    match expression {
        Expr::Path(path) if path.qself.is_none() => path.path.get_ident().map(ToString::to_string),
        Expr::Paren(inner) => variable(&inner.expr),
        _ => None,
    }
}

fn literal(expression: &Expr) -> Option<u64> {
    let Expr::Lit(expression) = expression else {
        return None;
    };
    let Lit::Int(value) = &expression.lit else {
        return None;
    };
    value.base10_parse().ok()
}

fn fold(loop_: &syn::ExprWhile, bytes: &str) -> Option<Fold> {
    let Expr::Binary(test) = loop_.cond.as_ref() else {
        return None;
    };
    let index = variable(&test.left)?;
    let count = literal(&test.right)?;
    if !matches!(test.op, BinOp::Lt(_)) || !(1..=16).contains(&count) || !safe_identifier(&index) {
        return None;
    }
    let [
        Stmt::Expr(Expr::Assign(write), Some(_)),
        Stmt::Expr(Expr::Binary(step), Some(_)),
    ] = loop_.body.stmts.as_slice()
    else {
        return None;
    };
    let value = variable(&write.left)?;
    if !safe_identifier(&value)
        || value == index
        || index == bytes
        || value == bytes
        || !matches!(step.op, BinOp::AddAssign(_))
        || variable(&step.left).as_deref() != Some(&index)
        || literal(&step.right) != Some(1)
    {
        return None;
    }
    let Expr::Binary(sum) = write.right.as_ref() else {
        return None;
    };
    let Expr::Binary(times) = sum.left.as_ref() else {
        return None;
    };
    let Expr::Cast(cast) = sum.right.as_ref() else {
        return None;
    };
    let Expr::Index(read) = cast.expr.as_ref() else {
        return None;
    };
    let radix = literal(&times.right)?;
    if !matches!(sum.op, BinOp::Add(_))
        || !matches!(times.op, BinOp::Mul(_))
        || variable(&times.left).as_deref() != Some(&value)
        || !(1..=65536).contains(&radix)
        || variable(&read.expr).as_deref() != Some(bytes)
        || !path_type(&cast.ty, "usize")
    {
        return None;
    }
    let reverse = if variable(&read.index).as_deref() == Some(&index) {
        false
    } else if matches!(read.index.as_ref(), Expr::Binary(reversed) if matches!(reversed.op, BinOp::Sub(_))
        && literal(&reversed.left) == Some(count-1) && variable(&reversed.right).as_deref() == Some(&index))
    {
        true
    } else {
        return None;
    };
    // The target usize is 64 bit. Bound every prefix, including the
    // multiply before the addition. A full-width result has a 65-bit limit.
    let maximum = (0..count).try_fold(0_u64, |v, _| v.checked_mul(radix)?.checked_add(255))?;
    Some(Fold {
        count,
        limit: u128::from(maximum) + 1,
        index,
        value,
        radix,
        reverse,
    })
}

struct Fold {
    count: u64,
    limit: u128,
    index: String,
    value: String,
    radix: u64,
    reverse: bool,
}

impl Fold {
    fn render(&self, crate_name: &str, function: &str, bytes: &str) -> String {
        let Self {
            count,
            limit,
            index,
            value,
            radix,
            reverse,
        } = self;
        let mut clauses = Vec::new();
        let mut expression = String::from("0");
        for position in 0..=*count {
            clauses.push(format!(
                "× (now.{index} ≡ {position} → now.{value} ≡ {expression})"
            ));
            if position == *count {
                break;
            }
            let offset = if *reverse {
                count - 1 - position
            } else {
                position
            };
            let next = format!("get_or now.{bytes}.now {offset} 0");
            expression = match position {
                0 => next,
                1 => format!("{expression} * {radix} + {next}"),
                _ => format!("({expression}) * {radix} + {next}"),
            };
        }
        let prefixes = clauses.join("\n      ");
        format!(
            "from RattleGenerated.Prelude use ThisTarget\n\
             mod invariants ⦃this_target : ThisTarget⦄ where\n\n\
             from Prim.Native.Nat use ℕ, ◌+◌, ◌-◌, ◌*◌, ◌<◌, ◌≤◌\n\
             from Rattle.{crate_name}.crate.given use {function}-given\n\
             from native.List use get_or, length\n\
             from std.Path use ◌≡◌\n\n\
             abbrev pub {function} {{𝓁}} : {function}-given {{𝓁, _}}\n\
             {function} = record {{\n  \
             loop-{index} = λ now.\n      \
             {count} ≤ length now.{bytes}.now × now.{index} ≤ {count} × now.{value} < {limit}\n      \
             {prefixes};\n  \
             loop-{index}-measure = λ now. {count} - now.{index};\n\
             }}\n"
        )
    }
}

pub(super) fn invariants(
    function: &ItemFn,
    crate_name: &str,
    bytes: &str,
) -> Result<Option<String>> {
    let mut loops = function
        .block
        .stmts
        .iter()
        .filter_map(|statement| match statement {
            Stmt::Expr(Expr::While(loop_), _) => Some(loop_),
            _ => None,
        });
    let Some(loop_) = loops.next() else {
        return Ok(None);
    };
    if loops.next().is_some() {
        return Err(reject(
            "the Anneal slice bridge admits one top-level fold loop",
        ));
    }
    let fold = fold(loop_, bytes)
        .ok_or_else(|| reject("unsupported slice fold for Rattle loop evidence"))?;
    Ok(Some(fold.render(
        crate_name,
        &function.sig.ident.to_string(),
        bytes,
    )))
}
