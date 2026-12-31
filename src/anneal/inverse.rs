//! Invert the closed AnTT module produced by Relation::render. The two
//! equations describe independent predicates on allowed returns.

use std::collections::BTreeSet;

use super::{
    Domain,
    lean::{self, Arithmetic, Comparison, Expr, Nat, Operator, Prop, Relation},
    reject,
};
use crate::Result;

pub(super) fn synthesize(specs: &str, domain: &Domain) -> Result<String> {
    let (signature, names) = lean::antt_signature(domain);
    let mut lines = declarations(specs);
    for expected in declarations(&signature) {
        if lines.next() != Some(expected) {
            return Err(reject(
                "unsupported AnTT imports or post signature for this domain",
            ));
        }
    }

    let mut offsets = BTreeSet::new();
    let mut equation = |some| {
        let pattern = if some { "(some value)" } else { "none" };
        let prefix = format!("post {names} {pattern} = ");
        let line = lines
            .next()
            .ok_or_else(|| reject("missing AnTT post equation"))?;
        let rhs = line
            .strip_prefix(&prefix)
            .ok_or_else(|| reject("unexpected AnTT post arguments or return pattern"))?;
        let mut parser = Parser {
            rest: rhs,
            domain,
            some,
            offsets: &mut offsets,
        };
        let prop = parser.expression(0)?.prop()?;
        if !parser.rest.is_empty() {
            return Err(reject("trailing syntax in AnTT post equation"));
        }
        Ok(prop)
    };
    let relation = Relation {
        none: equation(false)?,
        some: equation(true)?,
    };
    if lines.next().is_some() || !declarations(specs).eq(declarations(&relation.render(domain))) {
        return Err(reject(
            "expected only the two canonical AnTT post equations",
        ));
    }

    let source = match domain {
        Domain::Scalars(inputs) => scalar_source(&relation, inputs.len()),
        Domain::Bytes(_) => slice_source(&relation, &offsets),
    };
    // This also checks the domain-specific projection conditions, including
    // whether either predicate can observe bytes beyond the slice.
    if lean::read(&source, domain)? != relation {
        return Err(reject(
            "synthesized Anneal specification changed the AnTT relation",
        ));
    }
    Ok(source)
}

// Preserve line boundaries, indentation and token boundaries. AnTT layout is
// significant, so only blank lines and redundant separating spaces are free.
fn declarations(source: &str) -> impl Iterator<Item = String> + '_ {
    source.lines().filter_map(|line| {
        let line = line.trim_end_matches(' ');
        if line.is_empty() {
            return None;
        }
        let mut normalized = String::new();
        for ch in line.chars() {
            if ch != ' ' || !normalized.ends_with(' ') {
                normalized.push(ch);
            }
        }
        Some(normalized)
    })
}

struct Parser<'s, 'a> {
    rest: &'s str,
    domain: &'a Domain,
    some: bool,
    offsets: &'a mut BTreeSet<u64>,
}

impl<'s> Parser<'s, '_> {
    fn token(&mut self) -> Result<&'s str> {
        if self.rest.is_empty() {
            return Err(reject("incomplete AnTT expression"));
        }
        let len = match self.rest.find([' ', '(', ')']) {
            Some(0) => 1,
            Some(len) => len,
            None => self.rest.len(),
        };
        let (token, rest) = self.rest.split_at(len);
        self.rest = rest.trim_start_matches(' ');
        Ok(token)
    }

    fn expect(&mut self, token: &str) -> Result<()> {
        if self.token()? != token {
            return Err(reject(format!("expected {token} in AnTT expression")));
        }
        Ok(())
    }

    // Every binary operand that isn't a leaf is parenthesized in the
    // canonical syntax. Each level therefore contains exactly one operator.
    fn expression(&mut self, depth: u8) -> Result<Expr> {
        if depth >= 64 {
            return Err(reject("AnTT expression nesting exceeds the limit"));
        }
        let left = self.atom(depth)?;
        let op = match self.token()? {
            "×" => Operator::And,
            "⊎" => Operator::Or,
            "≡" => Operator::Compare(Comparison::Eq),
            "<" => Operator::Compare(Comparison::Lt),
            "≤" => Operator::Compare(Comparison::Le),
            "+" => Operator::Math(Arithmetic::Add),
            "-" => Operator::Math(Arithmetic::Sub),
            "*" => Operator::Math(Arithmetic::Mul),
            "/" => Operator::Math(Arithmetic::Div),
            "%" => Operator::Math(Arithmetic::Rem),
            _ => return Err(reject("unsupported AnTT operator")),
        };
        op.compose(left, self.atom(depth)?)
    }

    fn atom(&mut self, depth: u8) -> Result<Expr> {
        let token = self.token()?;
        if token == "(" {
            let expr = if self.rest.starts_with("length ") || self.rest.starts_with("get_or ") {
                if !matches!(self.domain, Domain::Bytes(_)) {
                    return Err(reject("AnTT list operations require a slice argument"));
                }
                let length = self.token()? == "length";
                self.expect("input")?;
                if length {
                    Expr::Nat(Nat::Length)
                } else {
                    let index = literal(self.token()?)?;
                    if index > lean::MAX_BYTE_OFFSET {
                        return Err(reject("AnTT byte offset exceeds the supported range"));
                    }
                    self.expect("0")?;
                    self.offsets.insert(index);
                    Expr::Nat(Nat::Byte(index))
                }
            } else {
                self.expression(depth + 1)?
            };
            self.expect(")")?;
            return Ok(expr);
        }
        let nat = if token == "value" {
            if !self.some {
                return Err(reject("value is bound only in the AnTT some equation"));
            }
            Nat::Returned
        } else if let Some(index) = token.strip_prefix("arg") {
            let index = index
                .parse()
                .map_err(|_| reject("invalid AnTT scalar argument"))?;
            if !matches!(self.domain, Domain::Scalars(args) if index < args.len()) {
                return Err(reject("unbound AnTT scalar argument"));
            }
            Nat::Scalar(index)
        } else {
            Nat::Literal(literal(token)?)
        };
        Ok(Expr::Nat(nat))
    }
}

fn literal(token: &str) -> Result<u64> {
    token
        .parse()
        .map_err(|_| reject("expected a supported AnTT natural literal"))
}

fn natural(nat: &Nat) -> String {
    match nat {
        Nat::Literal(n) => n.to_string(),
        Nat::Scalar(i) => format!("arg{i}.toNat"),
        Nat::Length => "count.toNat".into(),
        Nat::Byte(i) => format!("byte{i}"),
        Nat::Returned => "bits.toNat".into(),
        Nat::Binary(op, left, right) => {
            format!("({} {} {})", natural(left), op.symbol(), natural(right))
        }
    }
}

fn predicate(prop: &Prop) -> String {
    match prop {
        Prop::Compare(cmp, left, right) => {
            let symbol = match cmp {
                Comparison::Eq => "=",
                Comparison::Lt => "<",
                Comparison::Le => "≤",
            };
            format!("{} {symbol} {}", natural(left), natural(right))
        }
        Prop::And(left, right) => format!("({} ∧ {})", predicate(left), predicate(right)),
        Prop::Or(left, right) => format!("({} ∨ {})", predicate(left), predicate(right)),
    }
}

fn returns(relation: &Relation, memory: &str, indent: &str) -> String {
    let none = predicate(&relation.none);
    let some = predicate(&relation.some);
    format!(
        "{indent}(out = .returned ⟨.optionVal none, {memory}⟩ ∧ ({none})) ∨
{indent}(∃ bits : BitVec 128,
{indent}  out = .returned ⟨.optionVal (some (.scalar ⟨.isize, false, bits⟩)), {memory}⟩ ∧
{indent}  ({some}))"
    )
}

const HEADER: &str = "module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics
";

const ROOT: &str = "noncomputable def specs : SpecsV2 := ⟨fun _ _ => True, selectedContract⟩
end Spec
end
";

// Only change the two delimiters generated by this module. The original
// authored specification stays byte-exact in its own Lean namespace.
pub(super) fn recovered(spec: &str) -> Result<String> {
    let body = spec
        .strip_prefix(HEADER)
        .and_then(|s| s.strip_suffix(ROOT))
        .ok_or_else(|| reject("missing generated specification boundaries"))?;
    Ok(format!(
        "{}{}{}",
        HEADER.replace("namespace Spec\n", "namespace Recovered\n"),
        body,
        ROOT.replace("end Spec\n", "end Recovered\n")
    ))
}

fn scalar_source(relation: &Relation, count: usize) -> String {
    let args = (0..count)
        .map(|i| format!("arg{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let values = (0..count)
        .map(|i| format!(".scalar ⟨.i8, false, BitVec.ofNat 128 arg{i}.toNat⟩"))
        .collect::<Vec<_>>()
        .join(", ");
    let post = returns(relation, "⟨[]⟩", "  ");
    format!(
        "{HEADER}
def asQuery ({args} : BitVec 8) : Query :=
  {{ args := [{values}], callerMem := ⟨[]⟩ }}

def postcondition ({args} : BitVec 8) (out : TerminalOut) : Prop :=
{post}

noncomputable def selectedContract (machine : Program) : Prop :=
  ∀ {args} : BitVec 8,
    let target := entryProgForBody machine 0
    let query := asQuery {args}
    SatisfiesPostV2 target query (postcondition {args}) ∧
      (¬ DivergesV2 target query) ∧
      ∃ output : TerminalOut, BehaviorV2 target query output ∧ postcondition {args} output

{ROOT}"
    )
}

fn slice_source(relation: &Relation, offsets: &BTreeSet<u64>) -> String {
    let mut reads = String::new();
    for index in offsets {
        reads.push_str(&format!(
            "    let byte{index} := readByte query.callerMem ptr {index}\n"
        ));
    }
    let post = returns(relation, "query.callerMem", "    ");
    format!(
        "{HEADER}
def byteNat : AllocByte → Nat
  | .uninit => 0
  | .init digits _ => digits.toNat

noncomputable def readByte (arena : CallerMemory) (start : PtrVal) (offset : Nat) : Nat :=
  match start.allocId with
  | none => 0
  | some address =>
    match findAllocation address arena.allocations with
    | none => 0
    | some region => byteNat ((region.bytes.drop (start.offsetBytes.toNat + offset)).headD .uninit)

noncomputable def postcondition (query : Query) (out : TerminalOut) : Prop :=
  match query.args with
  | [.slicePtr ptr count] =>
{reads}{post}
  | _ => False

noncomputable def selectedContract (machine : Program) : Prop :=
  ∀ query : Query,
    match Trusted.MirSemantics.getElem? machine.bodies 0 with
    | none => False
    | some body =>
      ValidEntryArgsV2 body query →
      SatisfiesPostV2 (entryProgForBody machine 0) query (postcondition query) ∧
      (¬ DivergesV2 (entryProgForBody machine 0) query) ∧
      ∃ output, BehaviorV2 (entryProgForBody machine 0) query output ∧ postcondition query output

{ROOT}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALAR: &str = "from Prim.Native.Nat use ℕ, ◌%◌, ◌*◌, ◌+◌, ◌-◌, ◌/◌, ◌<◌, ◌≤◌
from std.Logic use ◌⊎◌
from std.Option use Option, none, some
from std.Path use ◌≡◌

abbrev pub post : ℕ → ℕ → Option ℕ → Type 0
post arg0 arg1 none = (arg0 < 5) ⊎ (arg1 ≡ 2)
post arg0 arg1 (some value) = (arg1 ≤ arg0) × (value ≡ ((((arg0 - 4) + (2 * arg1)) / 3) % 8))
";

    fn scalars() -> Domain {
        Domain::Scalars(vec!["first".into(), "second".into()])
    }

    #[test]
    fn preserves_independent_predicates_and_natural_arithmetic() {
        let domain = scalars();
        let source = synthesize(
            &SCALAR.replace(" = ", "   =  ").replace('\n', "\r\n"),
            &domain,
        )
        .unwrap();
        assert_eq!(
            lean::read(&source, &domain).unwrap().render(&domain),
            SCALAR
        );
        assert!(source.contains("arg0 arg1 : BitVec 8"));
        assert!(source.contains("arg0.toNat < 5 ∨ arg1.toNat = 2"));
        assert!(source.contains("bits.toNat = ((((arg0.toNat - 4) + (2 * arg1.toNat)) / 3) % 8)"));
        assert!(source.contains("¬ DivergesV2 target query"));
        assert!(source.contains("BehaviorV2 target query output ∧ postcondition arg0 arg1 output"));
        assert!(!source.contains("theorem"));
    }

    #[test]
    fn respects_the_input_and_result_binders_and_the_entire_module() {
        for changed in [
            SCALAR.replace("std.Path", "My.Path"),
            SCALAR.replace("Type 0", "Type 1"),
            SCALAR.replace("post arg0 arg1 none", "post arg1 arg0 none"),
            SCALAR.replace("some value", "some arg0"),
            SCALAR.replace("arg0 < 5", "value < 5"),
            SCALAR.replace("arg0 < 5", "arg2 < 5"),
            SCALAR.replace("arg0 < 5", "(length input) < 5"),
            SCALAR.replace("arg0 < 5", "arg0 < 05"),
            SCALAR.replace("arg0 < 5", "arg0 < 18446744073709551616"),
            SCALAR.replace("arg0 < 5", "arg0 + 5"),
            SCALAR.replace("arg0 < 5", "arg0 < (5 < 3)"),
            SCALAR.replace("2 * arg1", "arg0 * arg1"),
            SCALAR.replace(" / 3", " / arg1"),
            SCALAR.replace(" % 8", " % 0"),
            SCALAR.replace(" + ", " + -- "),
            SCALAR.replace("(2 * arg1)", "2 * arg1"),
            SCALAR.replace(" = (arg0", " =\n(arg0"),
            SCALAR.replace("value ≡", "arg1 ≡"),
            format!("{SCALAR}post arg0 arg1 none = 1 ≡ 1\n"),
            format!("{SCALAR}from Other use f\n"),
        ] {
            assert!(
                synthesize(&changed, &scalars()).is_err(),
                "accepted {changed}"
            );
        }
    }

    #[test]
    fn limits_both_nesting_and_expanded_expression_size() {
        let deep = format!("{}1{} < 5", "(".repeat(1024), " + 1)".repeat(1024));
        let mut wide = "arg0 < 5".to_owned();
        for _ in 0..11 {
            wide = format!("({wide}) ⊎ ({wide})");
        }
        for case in [deep, wide] {
            assert!(synthesize(&SCALAR.replace("arg0 < 5", &case), &scalars()).is_err());
        }
    }

    #[test]
    fn projects_only_guarded_reads_and_preserves_caller_memory() {
        let domain = Domain::Bytes("packet".into());
        let (header, _) = lean::antt_signature(&domain);
        let spec = format!("{header}post input none = (length input) < 16
post input (some value) = (16 ≤ (length input)) × (value ≡ ((get_or input 15 0) + (get_or input 15 0)))
");
        let source = synthesize(&spec, &domain).unwrap();
        assert_eq!(lean::read(&source, &domain).unwrap().render(&domain), spec);
        assert_eq!(source.matches("let byte").count(), 1);
        assert!(source.contains("let byte15 := readByte query.callerMem ptr 15"));
        assert!(source.contains("ValidEntryArgsV2 body query →"));
        assert!(source.contains("bits.toNat = (byte15 + byte15)"));
        assert_eq!(source.matches(", query.callerMem⟩").count(), 2);
        for changed in [
            spec.replace("input 15 0", "input 15 1"),
            spec.replace("16", "17").replace("input 15 0", "input 16 0"),
            spec.replace("input 15 0", "input arg0 0"),
            spec.replace("(length input)", "arg0"),
            spec.replace("16 ≤ (length input)", "15 ≤ (length input)"),
            spec.replace("(length input) < 16", "(length input) < 15"),
        ] {
            assert!(synthesize(&changed, &domain).is_err(), "accepted {changed}");
        }
    }

    #[test]
    fn emits_only_the_reads_needed_from_zero_through_sixteen() {
        let domain = Domain::Bytes("packet".into());
        let (header, _) = lean::antt_signature(&domain);
        for count in [0, 16] {
            let sum = (0..count).fold("(length input)".to_owned(), |sum, i| {
                format!("({sum} + (get_or input {i} 0))")
            });
            let spec = format!(
                "{header}post input none = (length input) < {count}
post input (some value) = ({count} ≤ (length input)) × (value ≡ {sum})
"
            );
            let source = synthesize(&spec, &domain).unwrap();
            assert_eq!(source.matches("let byte").count(), count);
            assert_eq!(lean::read(&source, &domain).unwrap().render(&domain), spec);
        }
    }
}
