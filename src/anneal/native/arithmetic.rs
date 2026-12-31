//! Checked interval interpretation of a small native arithmetic contract.
//! No untrusted identifiers, numeric spellings or terms enter the templates.
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Operation {
    Add,
    Multiply,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Arithmetic {
    operation: Operation,
    operand: u8,
    low: u16,
    high: u16,
}

fn number(text: &str) -> Option<u16> {
    let value = text.parse::<u16>().ok()?;
    (value <= 256 && value.to_string() == text).then_some(value)
}

impl Arithmetic {
    pub(super) fn parse(input: &str, requires: &[&str], ensures: &[&str]) -> Option<Self> {
        let ["result", "≡", name, op, literal] = ensures else {
            return None;
        };
        if *name != input {
            return None;
        }
        let operand = u8::try_from(number(literal)?).ok()?;
        let operation = match *op {
            "+" => Operation::Add,
            "*" => Operation::Multiply,
            _ => return None,
        };
        // A product of inequalities means conjunction in this fragment of AnTT.
        // Intersect in u16 so 255 inclusive has an exact exclusive endpoint.
        let (mut low, mut high) = (0, 256);
        for term in requires.split(|token| *token == "×") {
            match term {
                [x, "<", k] if *x == input => high = high.min(number(k)?),
                [x, "≤", k] if *x == input => high = high.min(number(k)? + 1),
                [k, "<", x] if *x == input => low = low.max(number(k)? + 1),
                [k, "≤", x] if *x == input => low = low.max(number(k)?),
                _ => return None,
            }
        }
        if low >= high {
            return None;
        }
        let max = (high - 1) as u8;
        match operation {
            Operation::Add => max.checked_add(operand)?,
            Operation::Multiply => max.checked_mul(operand)?,
        };
        Some(Self {
            operation,
            operand,
            low,
            high,
        })
    }

    pub(super) fn interval(self) -> Range<u16> {
        self.low..self.high
    }

    pub(super) fn body(self, input: &syn::Ident) -> syn::Block {
        let n = proc_macro2::Literal::u8_unsuffixed(self.operand);
        match self.operation {
            Operation::Add => syn::parse_quote!({ #input + #n }),
            Operation::Multiply => syn::parse_quote!({ #input * #n }),
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self.operation {
            Operation::Add => "bounded_add_u8",
            Operation::Multiply => "bounded_mul_u8",
        }
    }

    pub(super) fn render(self, template: &str) -> String {
        let (op, symbol) = match self.operation {
            Operation::Add => ("add", "+"),
            Operation::Multiply => ("mul", "*"),
        };
        template
            .replace("__LOW__", &self.low.to_string())
            .replace("__HIGH__", &self.high.to_string())
            .replace("__OPERAND__", &self.operand.to_string())
            .replace("__OP__", op)
            .replace("__SYMBOL__", symbol)
    }
}
