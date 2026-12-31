#![doc = include_str!("../README.md")]
use serde::Serialize;

pub type Result<T> = std::result::Result<T, Diagnostic>;

/// Structured, source-relative diagnostic without embedding the input text.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl Diagnostic {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            line: None,
            column: None,
        }
    }

    /// Convert a byte offset to one-based line and character column.
    pub fn at(code: &'static str, message: impl Into<String>, source: &str, offset: usize) -> Self {
        let mut end = offset.min(source.len());
        while !source.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = &source[..end];
        let last = prefix.rsplit('\n').next().unwrap_or_default();
        Self {
            line: Some(prefix.bytes().filter(|b| *b == b'\n').count() + 1),
            column: Some(last.chars().count() + 1),
            ..Self::new(code, message)
        }
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] ", self.code)?;
        if let (Some(line), Some(column)) = (self.line, self.column) {
            write!(f, "{line}:{column} ")?;
        }
        f.write_str(&self.message)
    }
}
impl std::error::Error for Diagnostic {}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Erasure {
    pub kind: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Projection {
    pub rust: String,
    pub erasures: Vec<Erasure>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnostic_locations_are_character_based_and_total() {
        let d = Diagnostic::at("E", "invalid", "abc\naπb", 6);
        assert_eq!((d.line, d.column), (Some(2), Some(2)));
        assert_eq!(
            Diagnostic::at("E", "end", "abc", usize::MAX).column,
            Some(4)
        );
    }
}

pub mod anneal;
pub mod batch;
pub mod checks;
pub mod crate_target;
pub mod forward;
pub mod modules;
pub mod package;
mod process;
pub mod project;
pub mod reverse;
mod tree;
pub use package::{to_rattle, to_rust, to_rust_program};
