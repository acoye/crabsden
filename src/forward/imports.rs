//! Separate independent branches of a mixed standard-library import before
//! selection. Keep the original file and its byte offsets for diagnostics.
use super::{Program, import_paths, validate::standard_path};
use syn::{Item, UseTree, Visibility, spanned::Spanned};

impl Program<'_> {
    // Rust allows an explicit namespace alias and its trait imports in
    // either order. The ordinary dependency walk still checks the alias,
    // including ambiguous definitions, attributes and unsupported paths.
    pub(super) fn index_io_imports(&mut self) {
        if !self.aliases.values().any(|path| io_namespace(path)) {
            return;
        }
        for (index, item) in self.file.items.iter().enumerate() {
            let Item::Use(import) = item else { continue };
            if import.leading_colon.is_some() {
                continue;
            }
            import_paths(&import.tree, vec![], &mut |path, _| {
                let [alias, item] = path else { return };
                if !self
                    .aliases
                    .get(alias)
                    .is_some_and(|path| io_namespace(path))
                {
                    return;
                }
                for method in io_methods(item) {
                    self.extensions.entry(method).or_default().push(index);
                }
            });
        }
    }

    pub(super) fn split_standard_imports(&self, host_only: bool) -> Option<String> {
        if self.bindings.contains_key("std") {
            return None;
        }
        let mut result = String::new();
        let mut start = 0;
        for item in &self.file.items {
            let Item::Use(import) = item else { continue };
            if !matches!(import.vis, Visibility::Inherited)
                || !import.attrs.is_empty()
                || super::has_glob(&import.tree)
            {
                continue;
            }
            let UseTree::Path(root) = &import.tree else {
                continue;
            };
            let UseTree::Group(group) = &*root.tree else {
                continue;
            };
            if root.ident != "std" || group.items.len() < 2 {
                continue;
            }
            // Never split an unknown branch away from a supported one.
            // In particular, a trait in an unsupported module might supply
            // an extension method even if its binding is never spelled.
            let mut portable = false;
            let mut separate = false;
            let mut host = false;
            let mut unknown = false;
            import_paths(&import.tree, vec![], &mut |path, _| {
                let supported = standard_path(path);
                if (matches!(path, [_, module, ..] if matches!(module.as_str(), "fs" | "env" | "process"))
                    || matches!(path, [_, module, item, ..] if module == "io" && (matches!(item.as_str(), "BufReader" | "BufWriter") || standard_stream(item))))
                    && (supported || independent(path))
                {
                    host = true;
                    portable |= path.len() == 2 || supported;
                    separate = true;
                } else if supported {
                    portable = true;
                } else if independent(path) {
                    separate = true;
                } else {
                    unknown = true;
                }
            });
            if unknown || !portable || !separate || (host_only && !host) {
                continue;
            }
            // Only cut at actual top-level commas. Braces preserve nested
            // groups, self imports and renames. No expression is reprinted.
            let replacement = if import.leading_colon.is_some() {
                "}; use ::std::{"
            } else {
                "}; use std::{"
            };
            for comma in group.items.pairs().take(group.items.len() - 1) {
                let range = comma.punct().expect("non-final pair").span().byte_range();
                result.push_str(&self.source[start..range.start]);
                result.push_str(replacement);
                start = range.end;
            }
        }
        if start == 0 {
            return None;
        }
        result.push_str(&self.source[start..]);
        Some(result)
    }
}

fn independent(path: &[String]) -> bool {
    match path {
        [_, module] => matches!(
            module.as_str(),
            "env" | "fs" | "io" | "process" | "thread" | "time" | "sync"
        ),
        [_, module, item] => {
            matches!(
                (module.as_str(), item.as_str()),
                ("fs", "File" | "OpenOptions" | "Metadata" | "Permissions")
                    | ("process", "Command" | "Stdio" | "ExitCode" | "Output")
                    | ("io", "BufReader" | "BufWriter")
                    | (
                        "time",
                        "Duration" | "Instant" | "SystemTime" | "SystemTimeError" | "UNIX_EPOCH"
                    )
                    | (
                        "sync",
                        "Arc" | "Weak" | "Mutex" | "RwLock" | "Once" | "OnceLock" | "atomic"
                    )
            )
        }
        _ => false,
    }
}

pub(super) fn io_namespace(path: &[String]) -> bool {
    matches!(path, [root, module] if root == "std" && module == "io")
}

pub(super) fn io_methods(trait_name: &str) -> &'static [&'static str] {
    match trait_name {
        "Read" => &[
            "read",
            "read_vectored",
            "read_to_end",
            "read_to_string",
            "read_exact",
            "by_ref",
            "bytes",
            "chain",
            "take",
        ],
        "BufRead" => &[
            "fill_buf",
            "consume",
            "read_until",
            "skip_until",
            "read_line",
            "split",
            "lines",
        ],
        "Write" => &[
            "write",
            "flush",
            "write_vectored",
            "write_all",
            "write_fmt",
            "by_ref",
        ],
        "Seek" => &["seek", "rewind", "stream_position", "seek_relative"],
        _ => &[],
    }
}

pub(super) const CURSOR_METHODS: &[&str] = &[
    "get_ref",
    "get_mut",
    "into_inner",
    "position",
    "set_position",
];

pub(super) fn standard_stream(item: &str) -> bool {
    matches!(
        item,
        "stdin"
            | "stdout"
            | "stderr"
            | "Stdin"
            | "Stdout"
            | "Stderr"
            | "StdinLock"
            | "StdoutLock"
            | "StderrLock"
    )
}

pub(super) fn io_path(path: &[String]) -> bool {
    let [root, module, item, rest @ ..] = path else {
        return false;
    };
    if root != "std" || module != "io" {
        return false;
    }
    if standard_stream(item)
        || matches!(
            item.as_str(),
            "copy" | "read_to_string" | "repeat" | "Repeat" | "empty" | "Empty" | "sink" | "Sink"
        )
    {
        return rest.is_empty();
    }
    let allowed = match item.as_str() {
        "Cursor" => CURSOR_METHODS,
        "SeekFrom" => &["Start", "End", "Current"],
        "IoSlice" | "IoSliceMut" => &["new"],
        other => io_methods(other),
    };
    match rest {
        [] => !allowed.is_empty(),
        [method] => {
            allowed.contains(&method.as_str())
                || (item == "Cursor" && matches!(method.as_str(), "new" | "default"))
        }
        _ => false,
    }
}
