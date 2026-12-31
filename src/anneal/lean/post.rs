//! Lower decision trees and the normalized sum of return cases to the same IR.

use super::{
    Bindings, Comparison, Cursor, MAX_BYTE_OFFSET, Nat, Prop, Relation, check_depth, expression,
    reject,
};
use crate::Result;

pub(super) struct Slice<'a> {
    pub query: &'a str,
    pub pointer: &'a str,
    pub access: &'a str,
}

struct Post<'a> {
    vars: Bindings,
    out: &'a str,
    slice: Option<Slice<'a>>,
    minimum: u64,
}

// A subtree need not contain both results. Only the complete postcondition
// must specify both. Factor a guard over all leaves of each kind.
struct Cases {
    none: Option<Prop>,
    some: Option<Prop>,
}

fn union(left: Option<Prop>, right: Option<Prop>) -> Option<Prop> {
    match (left, right) {
        (Some(l), Some(r)) => Some(l.or(r)),
        (l, r) => l.or(r),
    }
}

impl Cases {
    fn under(self, guard: Prop) -> Result<Self> {
        let cases = match (self.none, self.some) {
            (Some(none), Some(some)) => Self {
                none: Some(guard.clone().and(none)),
                some: Some(guard.and(some)),
            },
            (Some(none), None) => Self {
                none: Some(guard.and(none)),
                some: None,
            },
            (None, Some(some)) => Self {
                none: None,
                some: Some(guard.and(some)),
            },
            (None, None) => return Err(reject("empty return case")),
        };
        cases.check()
    }

    fn check(self) -> Result<Self> {
        for prop in [&self.none, &self.some].into_iter().flatten() {
            prop.size(0)?;
        }
        Ok(self)
    }
}

pub(super) fn parse(
    cursor: &mut Cursor<'_, '_>,
    vars: Bindings,
    out: &str,
    slice: Option<Slice<'_>>,
) -> Result<Relation> {
    let mut post = Post {
        vars,
        out,
        slice,
        minimum: 0,
    };
    let cases = post.cases(cursor, None, 0)?;
    let (Some(none), Some(some)) = (cases.none, cases.some) else {
        return Err(reject(
            "a Lean postcondition requires both Some and None return branches",
        ));
    };
    // Anneal may observe the allocation beyond the end of the slice, where
    // get_or returns zero. Require a definite result at every short length,
    // treating all bytes and the returned number as unknown.
    for length in 0..post.minimum {
        if at_length(&none, length) != Some(true) || at_length(&some, length) != Some(false) {
            return Err(reject(
                "short slices must admit None and exclude Some independently of allocation bytes",
            ));
        }
    }
    Ok(Relation { none, some })
}

impl Post<'_> {
    fn fresh(&self, name: &str) -> Result<()> {
        if name == self.out
            || self.vars.contains_key(name)
            || self.vars.contains_key(&format!("{name}.toNat"))
            || self
                .slice
                .as_ref()
                .is_some_and(|s| [s.query, s.pointer, s.access].contains(&name))
        {
            return Err(reject("shadowing a Lean contract binding is unsupported"));
        }
        Ok(())
    }

    fn binding(&mut self, cursor: &mut Cursor<'_, '_>) -> Result<Nat> {
        if cursor.take(":") {
            cursor.expect("Nat")?;
        }
        cursor.expect(":=")?;
        if let Some(slice) = &self.slice
            && cursor.take(slice.access)
        {
            cursor.expect(&format!("{}.callerMem {}", slice.query, slice.pointer))?;
            let index = cursor
                .next()
                .and_then(|token| token.parse::<u64>().ok())
                .filter(|index| *index <= MAX_BYTE_OFFSET)
                .ok_or_else(|| {
                    reject(format!(
                        "expected a constant byte offset in 0..={MAX_BYTE_OFFSET}"
                    ))
                })?;
            self.minimum = self.minimum.max(index + 1);
            Ok(Nat::Byte(index))
        } else {
            expression(cursor, &self.vars, 0, 0)?.nat()
        }
    }

    fn cases(
        &mut self,
        cursor: &mut Cursor<'_, '_>,
        guard: Option<Prop>,
        depth: u8,
    ) -> Result<Cases> {
        check_depth(depth)?;
        if cursor.take("let") {
            let name = cursor.identifier()?;
            self.fresh(name)?;
            let value = self.binding(cursor)?;
            cursor.take(";");
            self.vars.insert(name.to_owned(), value);
            let cases = self.cases(cursor, guard, depth + 1)?;
            self.vars.remove(name);
            return Ok(cases);
        }
        if cursor.take("(") {
            if guard.is_none() && cursor.peek() == Some(self.out) {
                self.returned(cursor, None)?;
                cursor.expect("∧ (")?;
                let none = expression(cursor, &self.vars, 0, 0)?.prop()?;
                cursor.expect(") ) ∨ (")?;
                let some = self.some(cursor, true)?;
                cursor.expect(")")?;
                return Ok(Cases {
                    none: Some(none),
                    some: Some(some),
                });
            }
            let cases = self.cases(cursor, guard, depth + 1)?;
            cursor.expect(")")?;
            return Ok(cases);
        }
        if cursor.take("if") {
            let test = expression(cursor, &self.vars, 0, 0)?.prop()?;
            cursor.expect("then")?;
            let opposite = test.complement();
            opposite.size(0)?;
            let yes = self.cases(cursor, Some(test), depth + 1)?;
            cursor.expect("else")?;
            let no = self.cases(cursor, Some(opposite), depth + 1)?;
            let cases = Cases {
                none: union(yes.none, no.none),
                some: union(yes.some, no.some),
            };
            return match guard {
                Some(g) => cases.under(g),
                None => cases.check(),
            };
        }
        let guard =
            guard.ok_or_else(|| reject("expected a conditional or normalized return relation"))?;
        if cursor.peek() == Some("∃") {
            let some = self.some(cursor, false)?;
            Cases {
                none: None,
                some: Some(guard.and(some)),
            }
            .check()
        } else {
            self.returned(cursor, None)?;
            Ok(Cases {
                none: Some(guard),
                some: None,
            })
        }
    }

    fn returned(&self, cursor: &mut Cursor<'_, '_>, bits: Option<&str>) -> Result<()> {
        cursor.expect(self.out)?;
        cursor.expect("= . returned ⟨ . optionVal")?;
        if let Some(bits) = bits {
            cursor.expect(&format!("(some (. scalar ⟨ . isize, false, {bits} ⟩))"))?;
        } else {
            cursor.expect("none")?;
        }
        cursor.expect(",")?;
        if let Some(slice) = &self.slice {
            cursor.expect(&format!("{}.callerMem", slice.query))?;
        } else {
            cursor.expect("⟨[]⟩")?;
        }
        cursor.expect("⟩")
    }

    fn some(&mut self, cursor: &mut Cursor<'_, '_>, normalized: bool) -> Result<Prop> {
        cursor.expect("∃")?;
        let bits = cursor.identifier()?;
        self.fresh(bits)?;
        cursor.expect(": BitVec 128 ,")?;
        self.returned(cursor, Some(bits))?;
        cursor.expect("∧")?;
        if normalized {
            cursor.expect("(")?;
        }
        let key = format!("{bits}.toNat");
        self.vars.insert(key.clone(), Nat::Returned);
        // In a conditional, an ungrouped disjunction or implication would
        // escape the conjunction with the required terminal output.
        let floor = if normalized { 0 } else { 2 };
        let prop = expression(cursor, &self.vars, floor, 0)?.prop()?;
        self.vars.remove(&key);
        if normalized {
            cursor.expect(")")?;
        }
        if !prop.uses_return() {
            return Err(reject(
                "Some proposition must refer to the returned witness",
            ));
        }
        Ok(prop)
    }
}

// Three-valued evaluation, restricted to literal and length comparisons.
fn at_length(prop: &Prop, length: u64) -> Option<bool> {
    let known = |term: &Nat| match term {
        Nat::Length => Some(length),
        Nat::Literal(n) => Some(*n),
        _ => None,
    };
    match prop {
        Prop::Compare(op, l, r) => {
            let (l, r) = (known(l)?, known(r)?);
            Some(match op {
                Comparison::Eq => l == r,
                Comparison::Lt => l < r,
                Comparison::Le => l <= r,
            })
        }
        Prop::And(l, r) | Prop::Or(l, r) => {
            let decisive = matches!(prop, Prop::Or(..));
            match (at_length(l, length), at_length(r, length)) {
                (l, r) if l == Some(decisive) || r == Some(decisive) => Some(decisive),
                (Some(_), Some(_)) => Some(!decisive),
                _ => None,
            }
        }
    }
}
