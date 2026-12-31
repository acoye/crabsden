//! Project supported Rattle source onto its executable Rust syntax.
mod assembly;
mod ast;
mod drop_bounds;
mod keyed;
mod levels;
mod lex;
mod metadata;
mod model;
mod named;
mod pin;

use crate::{Diagnostic, Erasure, Projection, Result};
pub(crate) use levels::{LevelExports, LevelImports};
use lex::{Kind, Lexer, Token, antt_end};
use std::ops::Range;

pub(crate) const MAX_NESTING: usize = 96;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Site {
    Function(usize, usize),
    Closure(usize, usize),
    AsyncBlock(usize, usize),
    GhostUse(usize),
    GhostField(usize),
    GhostDeclaration(usize),
    GhostDefinition(usize),
    Level(usize),
    ProofStatement(usize),
}

struct Guard {
    site: Site,
    offset: usize,
    ghost_names: Vec<String>,
}

struct Plan<'a> {
    source: &'a str,
    preview: Vec<u8>,
    guards: Vec<Guard>,
    erasures: Vec<Erasure>,
    pins: Vec<usize>,
    finishes: Vec<usize>,
    levels: levels::Markers,
    assembly: assembly::Markers,
}

/// Erase supported proof syntax and return Rust source with original byte ranges.
///
/// This validates syntax and rejects selected Rattle-only executable constructs.
/// Use rustc in the destination crate to check types, macros and linkage.
pub fn project(source: &str) -> Result<Projection> {
    project_with_dialect(source, false)
}

pub(crate) fn project_with_dialect(source: &str, rust_dialect: bool) -> Result<Projection> {
    Ok(project_inner(source, rust_dialect, false, &LevelImports::new())?.0)
}

/// Only crate roots in a declared graph can use evidence from another root.
pub(crate) fn project_with_levels(
    source: &str,
    imports: &LevelImports<'_>,
) -> Result<(Projection, LevelExports)> {
    project_inner(source, false, false, imports)
}

/// Keep validated dialect attributes attached to their own modules during
/// discovery. Ordinary projection still removes them from the emitted Rust.
pub(crate) fn module_syntax(source: &str, rust_dialect: bool) -> Result<syn::File> {
    let (body, _) = crate::crate_target::memory::prepare(source, rust_dialect)?;
    let prepared = crate::crate_target::tls_runtime::prepare(&body, rust_dialect)?;
    crate::forward::parse(
        &project_inner(&prepared.text, rust_dialect, true, &LevelImports::new())?
            .0
            .rust,
    )
}

// Only structural native adapters see this intermediate representation.
// Validation still runs on all emitted code, including macro initializers.
pub(crate) fn preview(source: &str) -> Result<String> {
    Ok(preview_with_ranges(source)?.0)
}

pub(crate) fn preview_with_ranges(source: &str) -> Result<(String, Vec<Erasure>)> {
    let plan = scan(source, true)?;
    Ok((
        String::from_utf8(plan.preview).expect("masking retains UTF-8 boundaries"),
        plan.erasures,
    ))
}

fn scan(source: &str, tls_preview: bool) -> Result<Plan<'_>> {
    let mut plan = Plan {
        source,
        preview: source.as_bytes().to_vec(),
        guards: Vec::new(),
        erasures: Vec::new(),
        pins: Vec::new(),
        finishes: Vec::new(),
        levels: levels::Markers::default(),
        assembly: assembly::Markers::default(),
    };
    plan.scan(tls_preview)?;
    Ok(plan)
}

// A remaining native declaration would compile as host TLS and silently
// acquire different initialization and destructor semantics.
fn reject_host_tls(source: &str, file: &syn::File) -> Result<()> {
    use syn::visit::Visit;
    struct Check(Option<usize>);
    impl Visit<'_> for Check {
        fn visit_macro(&mut self, mac: &syn::Macro) {
            if let Some(last) = mac.path.segments.last()
                && crate::forward::name(&last.ident) == "thread_local"
            {
                self.0.get_or_insert(last.ident.span().byte_range().start);
            }
        }
    }
    let mut check = Check(None);
    check.visit_file(file);
    if let Some(offset) = check.0 {
        return Err(fail(
            source,
            "thread-local",
            "unresolved native thread_local! cannot use Rust destructor semantics",
            offset,
        ));
    }
    Ok(())
}

fn project_inner(
    source: &str,
    rust_dialect: bool,
    keep_dialect: bool,
    imports: &LevelImports<'_>,
) -> Result<(Projection, LevelExports)> {
    let mut plan = scan(source, false)?;
    let mut dispatch = Vec::new();
    let mut keys = keyed::Exports::default();
    let preview = str::from_utf8(&plan.preview).expect("the projection masks whole UTF-8 ranges");
    let (file, witness) = match syn::parse_file(preview) {
        Ok(file) => (file, String::new()),
        Err(error) => {
            let named = (!rust_dialect && preview.contains("impl") && preview.contains("as"))
                .then(|| {
                    if keyed::candidate(&plan) {
                        keyed::provider(&mut plan, &mut dispatch, &mut keys)
                    } else {
                        named::project(&mut plan, &mut dispatch)
                    }
                })
                .flatten();
            named.ok_or_else(|| {
                fail(
                    source,
                    "unsupported-syntax",
                    format!("projected source did not parse as Rust: {error}"),
                    error.span().byte_range().start,
                )
            })?
        }
    };
    plan.assembly.validate(source, &file, rust_dialect)?;
    let mut exports = plan
        .levels
        .validate(source, &file, &mut plan.erasures, imports)?;
    let drops = model::field_drops(&file);
    let attributes = ast::validate(source, &file, &plan.guards, &plan.erasures, &drops)?;
    if !rust_dialect
        && !attributes.iter().any(|e| e.kind == "attribute:dialect")
        && source.contains("thread_local")
    {
        reject_host_tls(source, &file)?;
    }
    plan.erasures.extend(attributes);
    model::erase(source, &file, &mut plan.erasures, drops)?;
    if !rust_dialect {
        drop_bounds::erase(source, &file, &mut plan.erasures)?;
    }
    let mut changes = pin::insertions(
        source,
        &file,
        &plan.pins,
        &plan.finishes,
        &mut plan.erasures,
        rust_dialect,
    )?;
    if keep_dialect {
        plan.erasures
            .retain(|edit| edit.kind != "attribute:dialect");
    }
    plan.erasures.sort_unstable_by_key(|edit| edit.start);
    changes.extend(dispatch);
    changes.extend(
        plan.erasures
            .iter()
            .map(|edit| (edit.start, edit.end, String::new())),
    );
    changes.sort_by_key(|&(start, end, _)| (start, end));
    let mut rust = String::new();
    let mut last = 0;
    for (start, end, replacement) in changes {
        if start < last {
            return Err(fail(
                source,
                "overlapping-erasure",
                "proof forms overlap",
                start,
            ));
        }
        rust.push_str(&source[last..start]);
        rust.push_str(&replacement);
        rust.extend(
            source[start..end]
                .chars()
                .filter(|ch| matches!(ch, '\r' | '\n')),
        );
        last = end;
    }
    rust.push_str(&source[last..]);
    rust.push_str(&witness);
    let projected = syn::parse_file(&rust).map_err(|error| {
        fail(
            source,
            "invalid-projection",
            format!("erasure left invalid Rust syntax: {error}"),
            plan.erasures.first().map_or(0, |edit| edit.start),
        )
    })?;
    if !keep_dialect && !rust_dialect {
        exports.1 = keyed::link(&file, &projected, &mut rust, imports, keys)?;
    }
    Ok((
        Projection {
            rust,
            erasures: plan.erasures,
        },
        exports,
    ))
}

fn fail(source: &str, code: &'static str, message: impl Into<String>, offset: usize) -> Diagnostic {
    Diagnostic::at(code, message, source, offset)
}

fn erasure(kind: impl Into<String>, start: usize, end: usize) -> Erasure {
    Erasure {
        kind: kind.into(),
        start,
        end,
    }
}

#[derive(Default)]
struct Frame {
    closing: Option<&'static str>,
    function: Option<usize>,
    level: Option<usize>,
    executable: bool,
    annotated_body: Option<usize>,
    pipes: Vec<usize>,
}

#[derive(Clone, Copy)]
enum Header {
    Function(usize),
    Closure(usize),
    AsyncBlock(usize),
}

impl Header {
    fn site(self, terminator: usize) -> Site {
        match self {
            Self::Function(start) => Site::Function(start, terminator),
            Self::Closure(start) => Site::Closure(start, terminator),
            Self::AsyncBlock(start) => Site::AsyncBlock(start, terminator),
        }
    }
}

impl Plan<'_> {
    fn scan(&mut self, tls_preview: bool) -> Result<()> {
        let source = self.source;
        let mut lexer = Lexer {
            source,
            pos: self.prefix(),
        };
        let mut frames = vec![Frame::default()];
        let mut previous: Option<Token<'_>> = None;
        while let Some(token) = lexer.next()? {
            let frame = frames.last_mut().expect("a root frame remains");
            if token.text == "asm"
                && let Some(next) = lexer.peek()?.filter(|tok| tok.text == "fn")
            {
                if frame.executable || qualified(previous) {
                    return Err(assembly::invalid(source, token.start));
                }
                self.assembly.mark(next.start);
                self.mask(token.start..token.end);
                self.erasures
                    .push(erasure("asm-qualifier", token.start, token.end));
            } else if matches!(token.text, "fn" | "Fn" | "FnMut" | "FnOnce")
                && !previous.is_some_and(|tok| matches!(tok.text, "fn" | "struct" | "::"))
                && let Some((range, argument)) = levels::callable(lexer)?
            {
                lexer.pos = range.end;
                self.levels.callable.insert(token.start, argument);
                self.mask(range.clone());
                self.erasures
                    .push(erasure("level-argument", range.start, range.end));
            } else if let Some(level) = frame.level
                && self.levels.clause(level, token, lexer)?
            {
                self.logic(level, token, &mut lexer)?;
                frame.level = None;
            } else if token.text == "&"
                && let Some(pin) = pin::marker(lexer)?
            {
                self.pins.push(token.start);
                self.mask(pin.start..pin.end);
                self.erasures
                    .push(erasure("pin-borrow", pin.start, pin.end));
                lexer.pos = pin.end;
            } else if token.text == "pin"
                && previous.is_some_and(|t| t.text == "(")
                && let Some(receiver) = lexer.peek()?.filter(|t| t.text == "self")
            {
                // Only an empty, structurally checked Future::finish can
                // discharge this marker after validating the complete AST.
                self.finishes.push(receiver.start);
                self.mask(token.start..token.end);
            } else if token.text == "async"
                && let Some((clause, after)) = async_clause(lexer)?
            {
                lexer = after;
                let terminator =
                    self.clauses(Header::AsyncBlock(token.start), clause, &mut lexer, true)?;
                frame.annotated_body = Some(terminator);
            } else if clause_start(token, lexer)?
                && let Some(header) = header(&self.preview, frame, token.start)
            {
                let terminator = self.clauses(header, token, &mut lexer, frame.executable)?;
                frame.annotated_body = Some(terminator);
                frame.function = None;
                frame.level = None;
            } else if token.text == "ghost" && lexer.at("{")? && !qualified(previous) {
                if previous.is_some_and(|tok| tok.text == "pub") {
                    return Err(fail(
                        source,
                        "ghost-import",
                        "an AnTT import cannot carry visibility",
                        token.start,
                    ));
                }
                self.ghost_use(token, &mut lexer, frame.executable)?;
            } else if token.text == "ghost" && !qualified(previous) && ghost_member(lexer)? {
                self.member(token, &mut lexer, frame.executable)?;
            } else if token.text == "prove" && lexer.at("!")? && !qualified(previous) {
                self.proof(token, &mut lexer)?;
            } else if token.text == "#"
                && let Some(open) = attribute_opener(lexer)?
            {
                lexer.pos = open.end;
                skip_group(&mut lexer, open, false)?;
            } else if token.text == "!"
                && let Some(open) = macro_opener(lexer, previous)?
            {
                if let Some(name) = previous.filter(|name| external_macro(name.text)) {
                    return Err(external_macro_error(source, name.start));
                }
                lexer.pos = open.end;
                let local = tls_preview && previous.is_some_and(|t| t.text == "thread_local");
                skip_group(&mut lexer, open, !local)?;
            } else if let Some(closing) = closer(token.text) {
                let body = token.text == "{"
                    && (frame.annotated_body == Some(token.start)
                        || frame.function.is_some_and(|start| {
                            syn::parse_str::<syn::Signature>(segment(
                                &self.preview,
                                start..token.start,
                            ))
                            .is_ok()
                        }));
                if body {
                    frame.function = None;
                }
                if token.text == "{" {
                    frame.level = None;
                }
                let executable = frame.executable || body;
                if frames.len() == MAX_NESTING {
                    return Err(fail(
                        source,
                        "nesting-limit",
                        "Rust syntax exceeds the projection nesting limit",
                        token.start,
                    ));
                }
                frames.push(Frame {
                    closing: Some(closing),
                    executable,
                    ..Frame::default()
                });
            } else if matches!(token.text, ")" | "]" | "}") {
                if frame.closing != Some(token.text) {
                    return Err(fail(
                        source,
                        "mismatched-delimiter",
                        "unexpected Rust closing delimiter",
                        token.start,
                    ));
                }
                frames.pop();
            } else if token.text == "fn"
                && lexer.peek()?.is_some_and(|next| next.kind == Kind::Word)
            {
                frame.function = Some(token.start);
                frame.level = self.binding(token, &mut lexer)?;
            } else if matches!(token.text, "impl" | "struct" | "trait") && frame.function.is_none()
            {
                frame.level = self.binding(token, &mut lexer)?;
            } else if token.text == ";" {
                frame.function = None;
                frame.level = None;
                frame.pipes.clear();
            } else if token.text == "|" {
                if frame.pipes.len() == 4 {
                    frame.pipes.remove(0);
                }
                frame.pipes.push(token.start);
            }
            previous = Some(token);
        }
        if frames.len() != 1 {
            return Err(fail(
                source,
                "unclosed-delimiter",
                "unclosed Rust delimiter",
                source.len(),
            ));
        }
        Ok(())
    }

    fn prefix(&mut self) -> usize {
        let mut pos = 0;
        if self.source.starts_with('\u{feff}') {
            pos = '\u{feff}'.len_utf8();
            self.mask(0..pos);
        }
        let text = &self.source[pos..];
        if let Some(after) = text.strip_prefix("#!")
            && !after.trim_start().starts_with('[')
        {
            let end = pos + text.find('\n').unwrap_or(text.len());
            self.mask(pos..end);
            pos = end;
        }
        pos
    }

    fn mask(&mut self, range: Range<usize>) {
        for byte in &mut self.preview[range] {
            if !matches!(*byte, b'\r' | b'\n') {
                *byte = b' ';
            }
        }
    }

    fn island(&self, lexer: &mut Lexer<'_>, executable: bool) -> Result<Range<usize>> {
        let open = lexer.peek()?.filter(|tok| tok.text == "{").ok_or_else(|| {
            fail(
                self.source,
                "expected-antt",
                "expected a braced AnTT payload",
                lexer.pos,
            )
        })?;
        let end = antt_end(self.source, open.start)?;
        if executable {
            lex::check_body_braces(self.source, open.start, end)?;
        }
        lexer.pos = end;
        Ok(open.start..end)
    }

    fn clauses(
        &mut self,
        header: Header,
        first: Token<'_>,
        lexer: &mut Lexer<'_>,
        executable: bool,
    ) -> Result<usize> {
        let mut token = first;
        let mut ghost_names = Vec::new();
        let marked = match header {
            Header::Function(start) if self.assembly.contains(start) => Some(start),
            _ => None,
        };
        let mut processor = false;
        loop {
            if marked.is_some() && !matches!(token.text, "for" | "requires" | "ensures") {
                return Err(assembly::invalid(self.source, token.start));
            }
            let mut starred = false;
            match token.text {
                "for" => {
                    if marked.is_none() || processor {
                        return Err(assembly::invalid(self.source, token.start));
                    }
                    assembly::processor(lexer, token.start)?;
                    processor = true;
                }
                "ghost" => {
                    let name = lexer
                        .next()?
                        .filter(|next| next.kind == Kind::Word)
                        .ok_or_else(|| {
                            fail(
                                self.source,
                                "ghost-parameter",
                                "expected a name in a ghost parameter",
                                lexer.pos,
                            )
                        })?;
                    if !lexer.eat(":")? {
                        return Err(fail(
                            self.source,
                            "ghost-parameter",
                            "expected a colon after the ghost parameter name",
                            name.end,
                        ));
                    }
                    ghost_names.push(name.text.trim_start_matches("r#").to_owned());
                }
                _ => {
                    starred = matches!(token.text, "requires" | "ensures") && lexer.eat("*")?;
                    if marked.is_some() && (starred || lexer.at("io")?) {
                        return Err(assembly::invalid(self.source, token.start));
                    }
                    if let Some(name) = lexer.peek()?.filter(|next| next.kind == Kind::Word) {
                        lexer.pos = name.end;
                    }
                }
            }
            let island = self.island(lexer, executable)?;
            let kind = if token.text == "for" {
                if !assembly::payload(&self.source[island.start + 1..island.end - 1]) {
                    return Err(assembly::invalid(self.source, island.start));
                }
                "processor-clause".to_owned()
            } else if starred {
                format!("{}*", token.text)
            } else {
                token.text.to_owned()
            };
            self.mask(token.start..island.end);
            self.erasures.push(erasure(kind, token.start, island.end));
            let next = lexer.peek()?.ok_or_else(|| {
                fail(
                    self.source,
                    "clause-terminator",
                    "expected a body or declaration after the Rattle clauses",
                    lexer.pos,
                )
            })?;
            if !clause_start(
                next,
                Lexer {
                    pos: next.end,
                    ..*lexer
                },
            )? {
                if let Some(start) = marked {
                    if !processor || next.text != "{" {
                        return Err(assembly::invalid(self.source, next.start));
                    }
                    self.assembly.attach(start, next.start);
                }
                if next.text != "{" && !(next.text == ";" && matches!(header, Header::Function(_)))
                {
                    return Err(fail(
                        self.source,
                        "clause-terminator",
                        "expected a body or declaration after the Rattle clauses",
                        next.start,
                    ));
                }
                self.guards.push(Guard {
                    site: header.site(next.start),
                    offset: first.start,
                    ghost_names,
                });
                return Ok(next.start);
            }
            lexer.pos = next.end;
            token = next;
        }
    }

    fn member(&mut self, ghost: Token<'_>, lexer: &mut Lexer<'_>, executable: bool) -> Result<()> {
        lexer.next()?; // Name already checked by ghost_member.
        let typed = lexer.eat(":")?;
        if typed {
            self.island(lexer, executable)?;
        }
        let defined = lexer.eat("=")?;
        if defined {
            self.island(lexer, executable)?;
        }
        let start = ghost.start;
        let (site, kind) = if lexer.eat(";")? {
            // A placeholder macro remains visible only to the syntax validator.
            self.mask(start..lexer.pos - 1);
            self.preview[start..ghost.end].copy_from_slice(b"X!() ");
            let site = if typed {
                Site::GhostDeclaration(start)
            } else {
                Site::GhostDefinition(start)
            };
            (site, "ghost-member")
        } else if typed && !defined && (lexer.at(",")? || lexer.at("}")?) {
            self.mask(start..lexer.pos);
            lexer.eat(",")?;
            self.preview[start..ghost.end].copy_from_slice(b"X: ()");
            (Site::GhostField(start), "ghost-field")
        } else {
            return Err(fail(
                self.source,
                "ghost-member",
                "expected a comma after an invariant field or a semicolon after a ghost member",
                lexer.pos,
            ));
        };
        self.guards.push(Guard {
            site,
            offset: start,
            ghost_names: Vec::new(),
        });
        self.erasures.push(erasure(kind, start, lexer.pos));
        Ok(())
    }

    fn ghost_use(
        &mut self,
        ghost: Token<'_>,
        lexer: &mut Lexer<'_>,
        executable: bool,
    ) -> Result<()> {
        let island = self.island(lexer, executable)?;
        if !lex::import_start(&self.source[island.start + 1..island.end - 1]) {
            return Err(fail(
                self.source,
                "ghost-import",
                "expected an AnTT import beginning with from or use",
                island.start,
            ));
        }
        if !lexer.eat(";")? {
            return Err(fail(
                self.source,
                "ghost-import",
                "an AnTT import item must end with a semicolon",
                island.end,
            ));
        }
        self.mask(ghost.start..lexer.pos - 1);
        // Keep a valid item in the preview so the AST can verify the grammar position.
        self.preview[ghost.start..ghost.end].copy_from_slice(b"X!() ");
        self.guards.push(Guard {
            site: Site::GhostUse(ghost.start),
            offset: ghost.start,
            ghost_names: Vec::new(),
        });
        self.erasures
            .push(erasure("ghost-import", ghost.start, lexer.pos));
        Ok(())
    }

    fn proof(&mut self, proof: Token<'_>, lexer: &mut Lexer<'_>) -> Result<()> {
        lexer.eat("!")?;
        let island = self.island(lexer, true)?;
        lexer.eat(";")?;
        self.mask(island.start + 1..island.end - 1);
        self.guards.push(Guard {
            site: Site::ProofStatement(proof.start),
            offset: proof.start,
            ghost_names: Vec::new(),
        });
        self.erasures.push(erasure("prove", proof.start, lexer.pos));
        Ok(())
    }
}

fn ghost_member(mut after: Lexer<'_>) -> Result<bool> {
    Ok(after.next()?.is_some_and(|tok| tok.kind == Kind::Word)
        && (after.at(":")? || after.at("=")?))
}

// Rattle permits contracts on async blocks but not on async closures.
fn async_clause(mut after: Lexer<'_>) -> Result<Option<(Token<'_>, Lexer<'_>)>> {
    after.eat("move")?;
    if let Some(first) = after.next()?
        && clause_start(first, after)?
    {
        return Ok(Some((first, after)));
    }
    Ok(None)
}

fn clause_start(token: Token<'_>, after: Lexer<'_>) -> Result<bool> {
    Ok(match token.text {
        "requires" | "ensures" | "ghost" => true,
        "for" => after.peek()?.is_some_and(|next| next.kind == Kind::String),
        "always" | "canceled" | "panics_only_if" | "spec" | "total_if" => after
            .peek()?
            .is_some_and(|next| next.text == "{" || next.kind == Kind::Word),
        _ => false,
    })
}

fn segment(source: &[u8], range: Range<usize>) -> &str {
    str::from_utf8(&source[range]).expect("the projection masks whole UTF-8 ranges")
}

fn header(source: &[u8], frame: &Frame, end: usize) -> Option<Header> {
    if let Some(start) = frame.function
        && syn::parse_str::<syn::Signature>(segment(source, start..end)).is_ok()
    {
        return Some(Header::Function(start));
    }
    for &start in frame.pipes.iter().rev() {
        let possible = format!("{} {{}}", segment(source, start..end));
        if syn::parse_str::<syn::ExprClosure>(&possible).is_ok() {
            return Some(Header::Closure(start));
        }
    }
    None
}

fn qualified(previous: Option<Token<'_>>) -> bool {
    previous.is_some_and(|tok| matches!(tok.text, "::" | "."))
}

fn closer(open: &str) -> Option<&'static str> {
    match open {
        "{" => Some("}"),
        "(" => Some(")"),
        "[" => Some("]"),
        _ => None,
    }
}

fn attribute_opener(mut lexer: Lexer<'_>) -> Result<Option<Token<'_>>> {
    lexer.eat("!")?;
    Ok(lexer.peek()?.filter(|tok| tok.text == "["))
}

fn macro_opener<'a>(
    mut lexer: Lexer<'a>,
    previous: Option<Token<'_>>,
) -> Result<Option<Token<'a>>> {
    let Some(name) = previous.filter(|tok| {
        tok.kind == Kind::Word
            && !matches!(
                tok.text,
                "return" | "break" | "yield" | "if" | "else" | "while" | "in" | "as"
            )
    }) else {
        return Ok(None);
    };
    if name.text == "macro_rules" {
        lexer.next()?;
    }
    Ok(lexer.peek()?.filter(|next| closer(next.text).is_some()))
}

fn external_macro(name: &str) -> bool {
    matches!(
        name.trim_start_matches("r#"),
        "include"
            | "include_str"
            | "include_bytes"
            | "env"
            | "option_env"
            | "asm"
            | "global_asm"
            | "naked_asm"
    )
}

fn external_macro_error(source: &str, offset: usize) -> Diagnostic {
    fail(
        source,
        "external-macro",
        "file, environment, and assembly macros are outside the self-contained Rust projection",
        offset,
    )
}

fn skip_group(lexer: &mut Lexer<'_>, open: Token<'_>, in_macro: bool) -> Result<()> {
    let mut stack = vec![Frame {
        closing: closer(open.text),
        ..Frame::default()
    }];
    let mut previous: Option<Token<'_>> = None;
    while let Some(token) = lexer.next()? {
        if token.kind == Kind::Word && external_macro(token.text) && (in_macro || lexer.at("!")?) {
            return Err(external_macro_error(lexer.source, token.start));
        }
        let frame = stack.last_mut().expect("group remains open");
        if in_macro {
            if token.text == "unsafe" {
                return Err(fail(
                    lexer.source,
                    "unsafe-runtime",
                    "unsafe macro tokens cannot be projected",
                    token.start,
                ));
            }
            if macro_extension(token, previous, *lexer)?
                || (clause_start(token, *lexer)?
                    && header(lexer.source.as_bytes(), frame, token.start).is_some())
            {
                return Err(fail(
                    lexer.source,
                    "proof-in-macro",
                    "proof syntax inside a macro token tree cannot be projected",
                    token.start,
                ));
            }
        }
        if let Some(closing) = closer(token.text) {
            if token.text == "{" && header(lexer.source.as_bytes(), frame, token.start).is_some() {
                frame.function = None;
            }
            if stack.len() == MAX_NESTING {
                return Err(fail(
                    lexer.source,
                    "nesting-limit",
                    "Rust syntax exceeds the projection nesting limit",
                    token.start,
                ));
            }
            stack.push(Frame {
                closing: Some(closing),
                ..Frame::default()
            });
        } else if matches!(token.text, ")" | "]" | "}") {
            if stack.pop().and_then(|frame| frame.closing) != Some(token.text) {
                return Err(fail(
                    lexer.source,
                    "mismatched-delimiter",
                    "unexpected Rust closing delimiter",
                    token.start,
                ));
            }
            if stack.is_empty() {
                return Ok(());
            }
        } else if token.text == "fn" && lexer.peek()?.is_some_and(|next| next.kind == Kind::Word) {
            frame.function = Some(token.start);
        } else if token.text == ";" {
            frame.function = None;
        }
        previous = Some(token);
    }
    Err(fail(
        lexer.source,
        "unclosed-delimiter",
        "unclosed Rust token group",
        open.start,
    ))
}

fn macro_extension(
    token: Token<'_>,
    previous: Option<Token<'_>>,
    mut after: Lexer<'_>,
) -> Result<bool> {
    Ok(match token.text {
        "prove" if !qualified(previous) => after.at("!")?,
        "&" => pin::marker(after)?.is_some(),
        "async" => async_clause(after)?.is_some(),
        "fn" | "Fn" | "FnMut" | "FnOnce"
            if !previous.is_some_and(|tok| matches!(tok.text, "fn" | "struct" | "::")) =>
        {
            levels::callable(after)?.is_some()
        }
        "ghost" => after.at("{")? || ghost_member(after)?,
        "level" => {
            previous.is_some_and(|tok| matches!(tok.text, "<" | ","))
                && after.peek()?.is_some_and(|tok| tok.kind == Kind::Word)
        }
        "requires" | "ensures" => {
            after.eat("*")?;
            after.eat("{")?
                || (after.next()?.is_some_and(|name| name.kind == Kind::Word) && after.at("{")?)
        }
        "#" => {
            if let Some(open) = attribute_opener(after)? {
                after.pos = open.end;
                if after.eat("derive")? && after.eat("(")? {
                    while let Some(path) = after.next()? {
                        if path.text == "Drop" {
                            return Ok(true);
                        }
                        if path.kind != Kind::Word && !matches!(path.text, "," | "::") {
                            break;
                        }
                    }
                    return Ok(false);
                }
                after.next()?.is_some_and(|attr| {
                    matches!(
                        attr.text,
                        "targets"
                            | "dialect"
                            | "total"
                            | "partial"
                            | "never_panics"
                            | "unconfined"
                            | "uses"
                            | "keyed_by"
                            | "derive_where"
                            | "dyn_form"
                            | "thread_local"
                    )
                })
            } else {
                false
            }
        }
        _ => false,
    })
}
