//! Recognize a closed fragment of Lean source. The arithmetic is parsed into
//! typed nodes after the Anneal query, return, and theorem shapes are checked.

use std::collections::BTreeMap;

use super::{Domain, reject};
use crate::Result;

mod post;

pub(super) const MAX_BYTE_OFFSET: u64 = 15;
// A tagged binary node contributes two JSON nesting levels. Leave room
// for the report envelope beneath serde_json's default depth limit.
const MAX_DEPTH: u8 = 56;
const MAX_NODES: usize = 4096;

pub(super) fn tokenize(mut input: &str) -> Result<Vec<&str>> {
    let mut tokens = Vec::new();
    while let Some(first) = input.chars().next() {
        if first.is_whitespace() {
            input = &input[first.len_utf8()..];
        } else if input.starts_with("--") {
            input = input.find('\n').map_or("", |offset| &input[offset..]);
        } else if let Some(after) = input.strip_prefix("/-") {
            let mut depth = 1usize;
            input = after;
            while depth != 0 {
                let Some(offset) = input.find(['/', '-']) else {
                    return Err(reject("unclosed Lean block comment"));
                };
                input = &input[offset..];
                if let Some(after) = input.strip_prefix("/-") {
                    depth += 1;
                    input = after;
                } else if let Some(after) = input.strip_prefix("-/") {
                    depth -= 1;
                    input = after;
                } else {
                    input = &input[1..];
                }
            }
        } else if first == '"' {
            let mut escaped = false;
            let mut end = None;
            for (offset, ch) in input.char_indices().skip(1) {
                if ch == '"' && !escaped {
                    end = Some(offset + 1);
                    break;
                }
                escaped = ch == '\\' && !escaped;
            }
            let end = end.ok_or_else(|| reject("unclosed Lean string"))?;
            tokens.push(&input[..end]);
            input = &input[end..];
        } else {
            let size =
                if unicode_ident::is_xid_start(first) || first == '_' || first.is_ascii_digit() {
                    symbol_size(input)
                } else if [":=", "=>", "->", "<=", ">=", "!="]
                    .iter()
                    .any(|pair| input.starts_with(pair))
                {
                    2
                } else {
                    first.len_utf8()
                };
            tokens.push(&input[..size]);
            input = &input[size..];
        }
    }
    Ok(tokens)
}

fn symbol_size(input: &str) -> usize {
    let mut chars = input.char_indices().peekable();
    let mut end = input.len();
    let numeric = chars
        .next()
        .is_some_and(|(_, first)| first.is_ascii_digit());
    while let Some((offset, ch)) = chars.next() {
        if unicode_ident::is_xid_continue(ch) || ch == '\'' || ch == '?' {
            continue;
        }
        if ch == '.'
            && !numeric
            && chars
                .peek()
                .is_some_and(|(_, next)| unicode_ident::is_xid_start(*next) || *next == '_')
        {
            continue;
        }
        end = offset;
        break;
    }
    end
}

struct Cursor<'tokens, 'src> {
    remaining: &'tokens [&'src str],
}

impl<'tokens, 'src> Cursor<'tokens, 'src> {
    fn new(remaining: &'tokens [&'src str]) -> Self {
        Self { remaining }
    }
    fn peek(&self) -> Option<&'src str> {
        self.remaining.first().copied()
    }
    fn next(&mut self) -> Option<&'src str> {
        let (&first, remaining) = self.remaining.split_first()?;
        self.remaining = remaining;
        Some(first)
    }
    fn take(&mut self, token: &str) -> bool {
        if self.peek() == Some(token) {
            self.next();
            true
        } else {
            false
        }
    }
    fn expect(&mut self, fragment: &str) -> Result<()> {
        for expected in tokenize(fragment)? {
            let actual = self.next();
            if actual != Some(expected) {
                return Err(reject(format!(
                    "unsupported Lean contract syntax: expected {expected}, found {}",
                    actual.unwrap_or("end of declaration")
                )));
            }
        }
        Ok(())
    }
    fn identifier(&mut self) -> Result<&'src str> {
        match self.next() {
            Some(identifier)
                if super::safe_identifier(identifier)
                    && !matches!(
                        identifier,
                        "module"
                            | "prelude"
                            | "public"
                            | "import"
                            | "section"
                            | "namespace"
                            | "open"
                            | "def"
                            | "end"
                            | "noncomputable"
                            | "if"
                            | "then"
                            | "else"
                            | "match"
                            | "with"
                            | "let"
                            | "fun"
                            | "by"
                            | "where"
                            | "in"
                            | "some"
                            | "none"
                            | "true"
                            | "false"
                    ) =>
            {
                Ok(identifier)
            }
            _ => Err(reject("expected a plain identifier in the Lean contract")),
        }
    }
    fn finish(self) -> Result<()> {
        if self.remaining.is_empty() {
            Ok(())
        } else {
            Err(reject("unsupported trailing Lean contract syntax"))
        }
    }
    fn typed_argument(&mut self, ty: &str) -> Result<&'src str> {
        self.expect("(")?;
        let name = self.identifier()?;
        self.expect(":")?;
        self.expect(ty)?;
        self.expect(")")?;
        Ok(name)
    }
}

struct Def<'tokens, 'src> {
    name: &'src str,
    contents: &'tokens [&'src str],
}

fn definitions<'tokens, 'src>(tokens: &'tokens [&'src str]) -> Result<Vec<Def<'tokens, 'src>>> {
    let mut cursor = Cursor::new(tokens);
    cursor.expect("module prelude public import Trusted.MirSemantics @[expose] public section namespace Spec open Trusted.MirAst Trusted.MirSemantics")?;
    let mut defs = Vec::new();
    while cursor.peek() != Some("end") {
        cursor.take("noncomputable");
        cursor.expect("def")?;
        let name = cursor.identifier()?;
        let end = cursor
            .remaining
            .iter()
            .position(|token| matches!(*token, "def" | "noncomputable" | "end"))
            .ok_or_else(|| reject("missing Lean declaration boundary"))?;
        if defs.iter().any(|def: &Def<'_, '_>| def.name == name) {
            return Err(reject("duplicate Lean definition name"));
        }
        let (contents, remaining) = cursor.remaining.split_at(end);
        defs.push(Def { name, contents });
        cursor.remaining = remaining;
    }
    cursor.expect("end Spec end")?;
    cursor.finish()?;
    Ok(defs)
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(super) enum Nat {
    Literal(u64),
    Scalar(usize),
    Length,
    Byte(u64),
    Returned,
    Binary(Arithmetic, Box<Nat>, Box<Nat>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
pub(super) enum Arithmetic {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(super) enum Prop {
    Compare(Comparison, Nat, Nat),
    And(Box<Prop>, Box<Prop>),
    Or(Box<Prop>, Box<Prop>),
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(super) enum Comparison {
    Eq,
    Lt,
    Le,
}

impl Prop {
    fn size(&self, depth: u8) -> Result<usize> {
        check_depth(depth)?;
        let depth = depth + 1;
        match self {
            Self::Compare(_, l, r) => bounded_size(l.size(depth)?, r.size(depth)?),
            Self::And(l, r) | Self::Or(l, r) => bounded_size(l.size(depth)?, r.size(depth)?),
        }
    }

    fn uses_return(&self) -> bool {
        match self {
            Self::Compare(_, l, r) => l.uses_return() || r.uses_return(),
            Self::And(l, r) | Self::Or(l, r) => l.uses_return() || r.uses_return(),
        }
    }

    fn and(self, right: Self) -> Self {
        Self::And(Box::new(self), Box::new(right))
    }
    fn or(self, right: Self) -> Self {
        Self::Or(Box::new(self), Box::new(right))
    }
    fn complement(&self) -> Self {
        match self {
            Self::Compare(Comparison::Lt, left, right) => {
                Self::Compare(Comparison::Le, right.clone(), left.clone())
            }
            Self::Compare(Comparison::Le, left, right) => {
                Self::Compare(Comparison::Lt, right.clone(), left.clone())
            }
            Self::Compare(Comparison::Eq, left, right) => Self::Compare(
                Comparison::Lt,
                left.clone(),
                right.clone(),
            )
            .or(Self::Compare(Comparison::Lt, right.clone(), left.clone())),
            Self::And(left, right) => left.complement().or(right.complement()),
            Self::Or(left, right) => left.complement().and(right.complement()),
        }
    }
    fn render(&self) -> String {
        match self {
            Self::Compare(operator, left, right) => {
                format!("{} {} {}", left.render(), operator.symbol(), right.render())
            }
            Self::And(left, right) => format!("({}) × ({})", left.render(), right.render()),
            Self::Or(left, right) => format!("({}) ⊎ ({})", left.render(), right.render()),
        }
    }
}

impl Comparison {
    fn symbol(&self) -> &'static str {
        match self {
            Self::Eq => "≡",
            Self::Lt => "<",
            Self::Le => "≤",
        }
    }
}

impl Arithmetic {
    pub(super) fn symbol(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
        }
    }
}

impl Nat {
    fn size(&self, depth: u8) -> Result<usize> {
        check_depth(depth)?;
        match self {
            Self::Binary(_, l, r) => bounded_size(l.size(depth + 1)?, r.size(depth + 1)?),
            _ => Ok(1),
        }
    }

    fn uses_return(&self) -> bool {
        match self {
            Self::Returned => true,
            Self::Binary(_, l, r) => l.uses_return() || r.uses_return(),
            _ => false,
        }
    }

    fn render(&self) -> String {
        match self {
            Self::Literal(value) => value.to_string(),
            Self::Scalar(index) => format!("arg{index}"),
            Self::Length => "(length input)".into(),
            Self::Byte(index) => format!("(get_or input {index} 0)"),
            Self::Returned => "value".into(),
            Self::Binary(op, left, right) => {
                format!("({} {} {})", left.render(), op.symbol(), right.render())
            }
        }
    }
}

pub(super) enum Expr {
    Nat(Nat),
    Prop(Prop),
}

// Check the expanded tree as well as parser recursion. A short sequence of
// lets can double the number of nodes at each step, or build a deep left spine.
fn check_depth(depth: u8) -> Result<()> {
    if depth >= MAX_DEPTH {
        return Err(reject("contract expression nesting exceeds the limit"));
    }
    Ok(())
}

fn bounded_size(left: usize, right: usize) -> Result<usize> {
    let size = 1 + left + right;
    if size > MAX_NODES {
        return Err(reject(
            "expanded contract expression exceeds the node limit",
        ));
    }
    Ok(size)
}

impl Expr {
    fn checked(self) -> Result<Self> {
        match &self {
            Self::Nat(n) => n.size(0)?,
            Self::Prop(p) => p.size(0)?,
        };
        Ok(self)
    }

    pub(super) fn nat(self) -> Result<Nat> {
        match self {
            Self::Nat(value) => Ok(value),
            _ => Err(reject("expected a natural expression in the contract")),
        }
    }
    pub(super) fn prop(self) -> Result<Prop> {
        match self {
            Self::Prop(value) => Ok(value),
            _ => Err(reject("expected a proposition in the contract")),
        }
    }
}

pub(super) enum Operator {
    Math(Arithmetic),
    Compare(Comparison),
    Reversed(Comparison),
    Ne,
    Implies,
    And,
    Or,
}

impl Operator {
    fn read(symbol: &str) -> Option<(u8, Self)> {
        let (level, operator) = match symbol {
            "→" | "->" => (0, Self::Implies),
            "∨" => (1, Self::Or),
            "∧" => (2, Self::And),
            "=" => (3, Self::Compare(Comparison::Eq)),
            "≠" | "!=" => (3, Self::Ne),
            "<" => (3, Self::Compare(Comparison::Lt)),
            "≤" | "<=" => (3, Self::Compare(Comparison::Le)),
            ">" => (3, Self::Reversed(Comparison::Lt)),
            "≥" | ">=" => (3, Self::Reversed(Comparison::Le)),
            "+" => (4, Self::Math(Arithmetic::Add)),
            "-" => (4, Self::Math(Arithmetic::Sub)),
            "*" => (5, Self::Math(Arithmetic::Mul)),
            "/" => (5, Self::Math(Arithmetic::Div)),
            "%" => (5, Self::Math(Arithmetic::Rem)),
            _ => return None,
        };
        Some((level, operator))
    }

    pub(super) fn compose(self, left: Expr, right: Expr) -> Result<Expr> {
        match self {
            Self::Math(op) => {
                let left = left.nat()?;
                let right = right.nat()?;
                match op {
                    Arithmetic::Mul
                        if !matches!(left, Nat::Literal(_))
                            && !matches!(right, Nat::Literal(_)) =>
                    {
                        return Err(reject(
                            "contract multiplication requires a literal coefficient",
                        ));
                    }
                    Arithmetic::Div | Arithmetic::Rem if !matches!(right, Nat::Literal(1..)) => {
                        return Err(reject(
                            "contract division and remainder require a positive literal divisor",
                        ));
                    }
                    _ => {}
                }
                Expr::Nat(Nat::Binary(op, Box::new(left), Box::new(right)))
            }
            Self::Compare(op) => Expr::Prop(Prop::Compare(op, left.nat()?, right.nat()?)),
            Self::Reversed(op) => Expr::Prop(Prop::Compare(op, right.nat()?, left.nat()?)),
            Self::Ne => {
                Expr::Prop(Prop::Compare(Comparison::Eq, left.nat()?, right.nat()?).complement())
            }
            Self::Implies => Expr::Prop(left.prop()?.complement().or(right.prop()?)),
            Self::And => Expr::Prop(left.prop()?.and(right.prop()?)),
            Self::Or => Expr::Prop(left.prop()?.or(right.prop()?)),
        }
        .checked()
    }
}

type Bindings = BTreeMap<String, Nat>;

fn expression(cursor: &mut Cursor<'_, '_>, vars: &Bindings, floor: u8, depth: u8) -> Result<Expr> {
    // Fully parenthesized operators consume two parser frames per IR node.
    if depth >= MAX_DEPTH * 2 {
        return Err(reject("Lean contract syntax nesting exceeds the limit"));
    }
    let mut left = if cursor.take("¬") {
        let inner = expression(cursor, vars, 3, depth + 1)?.prop()?;
        Expr::Prop(inner.complement()).checked()?
    } else if cursor.take("(") {
        let inner = expression(cursor, vars, 0, depth + 1)?;
        cursor.expect(")")?;
        inner
    } else {
        let token = cursor
            .next()
            .ok_or_else(|| reject("incomplete Lean contract expression"))?;
        let number = if let Some(value) = vars.get(token) {
            value.clone()
        } else if token.bytes().all(|ch| ch.is_ascii_digit()) {
            Nat::Literal(
                token
                    .parse()
                    .map_err(|_| reject("Lean natural literal exceeds the supported range"))?,
            )
        } else {
            return Err(reject(format!(
                "unsupported operand in the Lean contract: {token}"
            )));
        };
        Expr::Nat(number)
    };
    let mut chain = 0;
    while let Some((precedence, operator)) = cursor.peek().and_then(Operator::read) {
        if precedence < floor {
            break;
        }
        chain += 1;
        if chain >= MAX_DEPTH {
            return Err(reject("Lean contract operator chain exceeds the limit"));
        }
        cursor.next();
        let next_floor = if matches!(operator, Operator::And | Operator::Or | Operator::Implies) {
            precedence
        } else {
            precedence + 1
        };
        let right = expression(cursor, vars, next_floor, depth + 1)?;
        left = operator.compose(left, right)?;
    }
    Ok(left)
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(super) struct Relation {
    pub(super) none: Prop,
    pub(super) some: Prop,
}

pub(super) fn antt_signature(domain: &Domain) -> (String, String) {
    let mut output = String::new();
    output.push_str("from Prim.Native.Nat use ℕ, ◌%◌, ◌*◌, ◌+◌, ◌-◌, ◌/◌, ◌<◌, ◌≤◌\n");
    output.push_str(
        "from std.Logic use ◌⊎◌\nfrom std.Option use Option, none, some\nfrom std.Path use ◌≡◌\n",
    );
    let (types, names) = match domain {
        Domain::Scalars(names) => (
            "ℕ → ".repeat(names.len()),
            (0..names.len())
                .map(|index| format!("arg{index}"))
                .collect::<Vec<_>>()
                .join(" "),
        ),
        Domain::Bytes(_) => {
            output.push_str("from native.List use get_or, length\nfrom std.List use List\n");
            ("List ℕ → ".into(), "input".into())
        }
    };
    output.push_str(&format!("\nabbrev pub post : {types}Option ℕ → Type 0\n"));
    (output, names)
}

impl Relation {
    pub(super) fn render(&self, domain: &Domain) -> String {
        let (mut output, names) = antt_signature(domain);
        output.push_str(&format!(
            "post {names} none = {}\npost {names} (some value) = {}\n",
            self.none.render(),
            self.some.render()
        ));
        output
    }
}

fn unique(names: &[&str]) -> Result<()> {
    if names
        .iter()
        .enumerate()
        .any(|(index, name)| names[..index].contains(name))
    {
        return Err(reject(
            "shadowing is outside the supported Lean contract fragment",
        ));
    }
    Ok(())
}

fn scalar_binders<'src>(cursor: &mut Cursor<'_, 'src>, count: usize) -> Result<Vec<&'src str>> {
    let mut names = Vec::new();
    for _ in 0..count {
        names.push(cursor.identifier()?);
    }
    unique(&names)?;
    cursor.expect(": BitVec 8")?;
    Ok(names)
}

fn query(definition: &Def<'_, '_>, count: usize) -> Result<()> {
    let mut cursor = Cursor::new(definition.contents);
    cursor.expect("(")?;
    let names = scalar_binders(&mut cursor, count)?;
    cursor.expect(") : Query := { args := [")?;
    for (index, variable) in names.iter().enumerate() {
        if index != 0 {
            cursor.expect(",")?;
        }
        cursor.expect(&format!(
            ". scalar ⟨ . i8, false, BitVec.ofNat 128 {variable}.toNat ⟩"
        ))?;
    }
    cursor.expect("], callerMem := ⟨[]⟩ }")?;
    cursor.finish()
}

fn behavior(cursor: &mut Cursor<'_, '_>, entry: &str, query: &str, post: &str) -> Result<()> {
    cursor.expect(&format!(
        "SatisfiesPostV2 {entry} {query} ({post}) ∧ (¬ DivergesV2 {entry} {query}) ∧ ∃"
    ))?;
    let output = cursor.identifier()?;
    if cursor.take(":") {
        cursor.expect("TerminalOut")?;
    }
    if output == query || output == entry || post.split_whitespace().any(|token| token == output) {
        return Err(reject("behavior witness shadows a contract input"));
    }
    cursor.expect(&format!(
        ", BehaviorV2 {entry} {query} {output} ∧ {post} {output}"
    ))?;
    Ok(())
}

fn scalar_contract(definition: &Def<'_, '_>, query: &str, post: &str, count: usize) -> Result<()> {
    let mut cursor = Cursor::new(definition.contents);
    let program = cursor.typed_argument("Program")?;
    cursor.expect(": Prop := ∀")?;
    let args = scalar_binders(&mut cursor, count)?;
    cursor.expect(", let")?;
    let entry = cursor.identifier()?;
    cursor.expect(&format!(":= entryProgForBody {program} 0 let"))?;
    let call = cursor.identifier()?;
    let params = args.join(" ");
    let mut local_names = args;
    local_names.extend([program, entry, call, query, post]);
    unique(&local_names)?;
    cursor.expect(&format!(":= {query} {params}"))?;
    behavior(&mut cursor, entry, call, &format!("{post} {params}"))?;
    cursor.finish()
}

fn scalar_post(definition: &Def<'_, '_>, count: usize) -> Result<Relation> {
    let mut cursor = Cursor::new(definition.contents);
    cursor.expect("(")?;
    let args = scalar_binders(&mut cursor, count)?;
    cursor.expect(")")?;
    let out = cursor.typed_argument("TerminalOut")?;
    if args.contains(&out) {
        return Err(reject("output shadows a scalar input"));
    }
    cursor.expect(": Prop :=")?;
    let vars = args
        .iter()
        .enumerate()
        .map(|(index, arg)| (format!("{arg}.toNat"), Nat::Scalar(index)))
        .collect();
    let relation = post::parse(&mut cursor, vars, out, None)?;
    cursor.finish()?;
    Ok(relation)
}

fn byte_value(definition: &Def<'_, '_>) -> Result<()> {
    let mut cursor = Cursor::new(definition.contents);
    cursor.expect(": AllocByte → Nat | . uninit => 0 | . init")?;
    let byte = cursor.identifier()?;
    cursor.expect(&format!("_ => {byte}.toNat"))?;
    cursor.finish()
}

fn byte_read(definition: &Def<'_, '_>, value: &str) -> Result<()> {
    let mut cursor = Cursor::new(definition.contents);
    let memory = cursor.typed_argument("CallerMemory")?;
    let pointer = cursor.typed_argument("PtrVal")?;
    let index = cursor.typed_argument("Nat")?;
    cursor.expect(&format!(
        ": Nat := match {pointer}.allocId with | none => 0 | some"
    ))?;
    let id = cursor.identifier()?;
    cursor.expect(&format!(
        "=> match findAllocation {id} {memory}.allocations with | none => 0 | some"
    ))?;
    let allocation = cursor.identifier()?;
    unique(&[memory, pointer, index, id, allocation, value])?;
    cursor.expect(&format!("=> {value} (({allocation}.bytes.drop ({pointer}.offsetBytes.toNat + {index})).headD . uninit)"))?;
    cursor.finish()
}

fn byte_contract(definition: &Def<'_, '_>, post: &str) -> Result<()> {
    let mut cursor = Cursor::new(definition.contents);
    let program = cursor.typed_argument("Program")?;
    cursor.expect(": Prop := ∀")?;
    let query = cursor.identifier()?;
    cursor.expect(&format!(": Query, match Trusted.MirSemantics.getElem? {program}.bodies 0 with | none => False | some"))?;
    let body = cursor.identifier()?;
    unique(&[program, query, body, post])?;
    cursor.expect(&format!("=> ValidEntryArgsV2 {body} {query} →"))?;
    behavior(
        &mut cursor,
        &format!("(entryProgForBody {program} 0)"),
        query,
        &format!("{post} {query}"),
    )?;
    cursor.finish()
}

fn byte_post(definition: &Def<'_, '_>, access: &str) -> Result<Relation> {
    let mut cursor = Cursor::new(definition.contents);
    let query = cursor.typed_argument("Query")?;
    let out = cursor.typed_argument("TerminalOut")?;
    cursor.expect(&format!(": Prop := match {query}.args with | [ . slicePtr"))?;
    let pointer = cursor.identifier()?;
    let length = cursor.identifier()?;
    cursor.expect("] =>")?;
    unique(&[query, out, pointer, length, access])?;
    let vars = Bindings::from([(format!("{length}.toNat"), Nat::Length)]);
    let slice = post::Slice {
        query,
        pointer,
        access,
    };
    let relation = post::parse(&mut cursor, vars, out, Some(slice))?;
    cursor.expect("| _ => False")?;
    cursor.finish()?;
    Ok(relation)
}

fn specs(definition: &Def<'_, '_>, contract: &str) -> Result<()> {
    if definition.name != "specs" {
        return Err(reject("the request must select Spec.specs"));
    }
    let mut cursor = Cursor::new(definition.contents);
    cursor.expect(&format!(": SpecsV2 := ⟨fun _ _ => True, {contract}⟩"))?;
    cursor.finish()
}

// Names are read from the same closed grammar that validated the spec.
// The proof emitter never pastes a formula or a tactic from the input.
pub(super) struct Symbols<'a> {
    pub post: &'a str,
    pub contract: &'a str,
    pub access: Option<&'a str>,
}

pub(super) fn symbols(input: &str) -> Result<Symbols<'_>> {
    let tokens = tokenize(input)?;
    let defs = definitions(&tokens)?;
    let (access, post, contract) = match defs.as_slice() {
        [_, post, contract, _] => (None, post, contract),
        [_, read, post, contract, _] => (Some(read.name), post, contract),
        _ => return Err(reject("unsupported Lean declarations for comparison")),
    };
    Ok(Symbols {
        post: post.name,
        contract: contract.name,
        access,
    })
}

pub(super) fn read(input: &str, domain: &Domain) -> Result<Relation> {
    let tokens = tokenize(input)?;
    let defs = definitions(&tokens)?;
    match (domain, defs.as_slice()) {
        (Domain::Scalars(args), [call, post, contract, root]) => {
            specs(root, contract.name)?;
            query(call, args.len())?;
            scalar_contract(contract, call.name, post.name, args.len())?;
            scalar_post(post, args.len())
        }
        (Domain::Bytes(_), [value, access, post, contract, root]) => {
            specs(root, contract.name)?;
            byte_value(value)?;
            byte_read(access, value.name)?;
            byte_contract(contract, post.name)?;
            byte_post(post, access.name)
        }
        _ => Err(reject(
            "unsupported set of declarations in the selected Lean specification",
        )),
    }
}

#[cfg(test)]
mod tests;
