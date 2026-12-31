//! A dependency import in the caller can be irrelevant to dispatch even
//! when it names a trait. Check the original spelling, all member uses and
//! the exact registry packages defining the reviewed public names. This
//! never registers these paths in the executable resolver.
use super::super::Closure;
use super::{BTreeSet, Diagnostic, Index, ModuleId, Result, name};
use std::path::Path;
use toml::Value;

#[derive(Debug, Default)]
pub(in crate::modules) struct Imports {
    packages: BTreeSet<&'static str>,
    json_value: bool,
    json_schema: bool,
    json_compact: bool,
    json_parser: bool,
    json_optional: bool,
    json_argument: bool,
    png_encoder: bool,
    zip_reader: bool,
}

impl Imports {
    pub(in crate::modules::slice) fn require_filesystem(&mut self) {
        self.packages.insert("rustix");
    }

    pub(in crate::modules::slice) fn require_flate2(&mut self) {
        self.packages.insert("flate2");
    }

    pub(in crate::modules::slice) fn require_zip(&mut self) {
        self.packages.insert("zip");
        self.zip_reader = true;
    }

    pub(in crate::modules::slice) fn require_png(&mut self) {
        self.packages.insert("png");
        self.png_encoder = true;
    }

    pub(in crate::modules::slice) fn require_json_value(&mut self, operations: &BTreeSet<String>) {
        self.packages.insert("serde_json");
        self.json_value = true;
        self.json_optional = operations.contains("from_slice_option");
        self.json_parser |= operations.contains("from_slice_owned");
        self.json_argument = operations.contains("serialize_argument");
        self.json_schema = operations.contains("from_value")
            || operations.contains("from_slice_owned")
            || self.json_argument
            || (self.json_optional && self.packages.contains("serde"));
        self.json_compact = operations.iter().any(|op| {
            matches!(
                op.as_str(),
                "to_vec" | "to_string" | "value_debug" | "serialize_argument"
            )
        });
        if self.json_schema {
            self.packages.insert("serde");
        }
    }

    pub(in crate::modules::slice) fn require_error_dependencies(
        &mut self,
        evidence: &crate::modules::ErrorParameter,
    ) -> Result<()> {
        self.packages.insert("thiserror");
        if evidence.json_from_slice {
            self.packages.insert("serde");
            self.json_parser = true;
        }
        for argument in std::iter::once(&evidence.argument)
            .chain(evidence.additional.iter().map(|p| &p.argument))
            .chain(evidence.wrapper_payloads.iter().map(|p| &p.argument))
            .chain(
                evidence
                    .related
                    .iter()
                    .flat_map(|b| b.payloads.iter().map(|p| &p.argument)),
            )
        {
            self.packages.insert(match argument.as_str() {
                "serde_json::Error" => "serde_json",
                "zip::result::ZipError" => "zip",
                "png::DecodingError" => "png",
                _ => return Err(super::unsupported()),
            });
        }
        Ok(())
    }

    pub(in crate::modules::slice) fn passive(
        &mut self,
        index: &Index<'_>,
        closure: &Closure,
        owner: &ModuleId,
        path: &[syn::Ident],
    ) -> bool {
        let names = path.iter().map(name).collect::<Vec<_>>();
        let Some(root) = names.first() else {
            return false;
        };
        let crate_root = owner[..super::super::root_depth(owner)].to_vec();
        if index.shadowed_macro(owner, root) || index.shadowed_macro(&crate_root, root) {
            return false;
        }
        let calls = |conflict: fn(&str) -> bool| {
            closure
                .callers
                .iter()
                .any(|(member, owners)| owners.contains_key(owner) && conflict(member))
        };
        let parts = names.iter().map(String::as_str).collect::<Vec<_>>();
        let package = match parts.as_slice() {
            // These public names are concrete types, never traits.
            [
                "flate2",
                "Compression" | "Decompress" | "FlushDecompress" | "Status",
            ]
            | ["flate2", "write", "GzEncoder" | "ZlibEncoder"]
            | ["flate2", "bufread", "GzDecoder"] => "flate2",
            ["png", "Encoder" | "ColorType" | "BitDepth"] => "png",
            // Value is an enum and json is a macro. Neither introduces a trait.
            [
                "serde_json",
                "Value" | "json" | "Map" | "to_vec" | "to_string" | "from_value",
            ] => "serde_json",
            ["zip", "ZipArchive"] => "zip",
            ["rustix", "fs", "Mode" | "OFlags" | "open" | "openat"] => "rustix",
            ["sha2", "Sha256"] => "sha2",
            // Digest and its OutputSizeUser supertrait.
            ["sha2", "Digest"]
                if !calls(|s| {
                    matches!(
                        s,
                        "new_with_prefix"
                            | "digest"
                            | "update"
                            | "chain_update"
                            | "finalize"
                            | "finalize_into"
                            | "finalize_reset"
                            | "finalize_into_reset"
                            | "reset"
                            | "output_size"
                            | "OutputSize"
                    )
                }) && (!calls(|s| s == "new")
                    || super::dispatch::constructors(closure, owner)) =>
            {
                "sha2"
            }
            ["serde", "Serialize" | "Deserialize"]
                if !calls(|s| {
                    matches!(s, "serialize" | "deserialize" | "deserialize_in_place")
                }) =>
            {
                "serde"
            }
            ["serde", "Serializer"]
                if !calls(|s| {
                    s.starts_with("serialize_")
                        || s.starts_with("collect_")
                        || s.starts_with("Serialize")
                        || matches!(s, "is_human_readable" | "Ok" | "Error")
                }) =>
            {
                "serde"
            }
            ["serde", "ser", "SerializeStruct"]
                if !calls(|s| {
                    matches!(s, "serialize_field" | "skip_field" | "end" | "Ok" | "Error")
                }) =>
            {
                "serde"
            }
            _ => return false,
        };
        self.packages.insert(package);
        true
    }

    pub(in crate::modules) fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    // Called only after the applicable manifest guard has ruled out workspace,
    // replacement, patch, target-specific and pre-2018 resolution.
    pub(in crate::modules) fn check(
        &self,
        base: &Path,
        manifest: &Value,
        lock: &str,
    ) -> Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        let invalid = || {
            if self.png_encoder {
                return super::super::png::invalid();
            }
            if self.zip_reader {
                return super::super::zip::invalid();
            }
            if self.json_value && self.packages.len() == 1 {
                return super::super::json::invalid();
            }
            Diagnostic::new(
                "unsupported-derive",
                "a passive import requires an unambiguous direct dependency and reviewed Cargo.lock entries",
            )
        };
        if base.ancestors().any(|dir| {
            [".cargo/config", ".cargo/config.toml"].iter().any(|file| {
                !matches!(std::fs::symlink_metadata(dir.join(file)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            })
        }) {
            return Err(invalid());
        }
        let data: Value = toml::from_str(lock).map_err(|_| invalid())?;
        let entries = data
            .get("package")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        let find = |key: &str| {
            let mut matches = entries
                .iter()
                .filter(|p| p.get("name").and_then(Value::as_str) == Some(key));
            let p = matches.next()?;
            matches.next().is_none().then_some(p)
        };
        let edge = |p: &Value, key: &str| {
            p.get("dependencies")
                .and_then(Value::as_array)
                .is_some_and(|deps| deps.iter().any(|d| d.as_str() == Some(key)))
        };
        let root = &manifest["package"];
        let package = root
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let local = find(package).ok_or_else(invalid)?;
        if local.get("source").is_some()
            || root.get("version").and_then(Value::as_str).is_none()
            || local.get("version") != root.get("version")
        {
            return Err(invalid());
        }
        let pinned = |key: &str, version: &str, checksum: &str, child: Option<&str>| {
            find(key).is_some_and(|p| {
                p.get("version").and_then(Value::as_str) == Some(version)
                    && p.get("source").and_then(Value::as_str)
                        == Some("registry+https://github.com/rust-lang/crates.io-index")
                    && p.get("checksum").and_then(Value::as_str) == Some(checksum)
                    && child.is_none_or(|dep| edge(p, dep))
            })
        };
        for &key in &self.packages {
            let dep = manifest
                .get("dependencies")
                .and_then(|d| d.get(key))
                .ok_or_else(invalid)?;
            if !edge(local, key)
                || package.replace('-', "_") == key
                || manifest
                    .get("lib")
                    .and_then(|lib| lib.get("name"))
                    .and_then(Value::as_str)
                    == Some(key)
                || [
                    "dependencies",
                    "dev-dependencies",
                    "dev_dependencies",
                    "build-dependencies",
                    "build_dependencies",
                ]
                .iter()
                .any(|table| {
                    manifest
                        .get(table)
                        .and_then(Value::as_table)
                        .is_some_and(|deps| {
                            deps.iter().any(|(name, d)| {
                                ((*table != "dependencies" || name != key)
                                    && name.replace('-', "_") == key)
                                    || d.get("package").and_then(Value::as_str) == Some(key)
                            })
                        })
                })
            {
                return Err(invalid());
            }
            let valid = match key {
                "rustix" => {
                    // Require the entire dependency closure of the checked
                    // adapter, including unique packages and all lock edges.
                    let lock: Value = toml::from_str(include_str!("../../../../runtime/filesystem/Cargo.lock"))
                        .map_err(|_| invalid())?;
                    dep.as_table().is_some_and(|table| table.len() == 2)
                        && !entries.iter().any(|other| other != local && other.get("dependencies")
                            .and_then(Value::as_array).is_some_and(|deps| deps.iter().any(|d| {
                                d.as_str().and_then(|v| v.split_whitespace().next()) == Some(key)
                            })))
                        && matches!(dep.get("version").and_then(Value::as_str), Some("1" | "1.1.6" | "=1.1.6"))
                        && matches!(dep.get("features").and_then(Value::as_array).map(Vec::as_slice),
                            Some([f]) if f.as_str() == Some("fs"))
                        && !manifest.get("features").and_then(Value::as_table).is_some_and(|table| {
                            table.values().filter_map(Value::as_array).flatten().filter_map(Value::as_str)
                                .any(|f| f.starts_with("rustix/") || f.starts_with("rustix?/"))
                        })
                        && lock["package"].as_array().is_some_and(|packages| {
                            packages.iter().filter(|p| p.get("source").is_some()).all(|p| {
                                p["name"].as_str().and_then(find) == Some(p)
                            })
                        })
                }
                "thiserror" => {
                    dep.as_str() == Some("2")
                        && pinned(
                            key,
                            "2.0.21",
                            "09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e",
                            Some("thiserror-impl"),
                        )
                        && pinned(
                            "thiserror-impl",
                            "2.0.21",
                            "fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524",
                            None,
                        )
                }
                "serde_json" => {
                    if self.json_optional {
                        let reviewed: Value = toml::from_str(include_str!("../../../../Cargo.lock"))
                            .map_err(|_| invalid())?;
                        let packages = reviewed["package"].as_array().ok_or_else(invalid)?;
                        if ["serde_json", "itoa", "memchr", "zmij", "serde", "serde_core"].iter().any(|name|
                            !find(name).is_some_and(|p| packages.contains(p)))
                            || entries.iter().any(|p| p != local &&
                                p.get("dependencies").and_then(Value::as_array).is_some_and(|deps| {
                                    deps.iter().filter_map(Value::as_str)
                                        .any(|d| d.split_whitespace().next() == Some(key))
                                }))
                        {
                            return Err(invalid());
                        }
                    }
                    if self.json_argument && !find(key).is_some_and(|p| edge(p, "serde") && edge(p, "serde_core")) {
                        return Err(invalid());
                    }
                    if self.json_parser {
                        // A second requester can silently unify features such
                        // as arbitrary_precision even with identical versions.
                        let source: Value = toml::from_str(include_str!("../../../../runtime/json_parser/source-lock.toml"))
                            .map_err(|_| invalid())?;
                        let reviewed = source["package"].as_array().ok_or_else(invalid)?;
                        if ["serde_json", "itoa", "memchr", "zmij"].iter().any(|name| {
                            !find(name).is_some_and(|p| reviewed.contains(p))
                        }) || entries.iter().any(|p| p != local &&
                            p.get("dependencies").and_then(Value::as_array).is_some_and(|deps| {
                                deps.iter().filter_map(Value::as_str)
                                    .any(|d| d.split_whitespace().next() == Some(key))
                            }))
                        {
                            return Err(invalid());
                        }
                    }
                    if self.json_compact && (!find(key).is_some_and(|p| edge(p, "zmij"))
                        || !pinned("zmij", "1.0.23",
                            "29666d0abbfad1e3dc4dcf6144730dd3a3ab225bbbdac83319345b1b44ccfc1b", None))
                    {
                        return Err(invalid());
                    }
                    if (self.json_value || self.json_parser)
                        && (find(key).is_some_and(|p| edge(p, "indexmap"))
                            || manifest
                                .get("features")
                                .and_then(Value::as_table)
                                .is_some_and(|features| {
                                    features
                                        .values()
                                        .filter_map(Value::as_array)
                                        .flatten()
                                        .filter_map(Value::as_str)
                                        .any(|feature| {
                                            feature.starts_with("serde_json/")
                                                || feature.starts_with("serde_json?/")
                                        })
                                }))
                    {
                        return Err(invalid());
                    }
                    (self.json_value
                        && !self.packages.contains("thiserror")
                        && matches!(dep.as_str(), Some("1" | "1.0.157" | "=1.0.157"))
                        && pinned(
                            key,
                            "1.0.157",
                            "debc07d7854b58dfc9e9b75c1ed833dbc8fa7e5a1458fc0c7e33d217567eb9cc",
                            None,
                        ))
                        || matches!(dep.as_str(), Some("1" | "1.0.154" | "=1.0.154"))
                            && pinned(
                                key,
                                "1.0.154",
                                "e7e9cc8b1b85264074fbcc02a88680c4096b1e47df8f739dceb03bf482f04bd6",
                                None,
                            )
                }
                "png" => {
                    if self.png_encoder && !super::super::png::reviewed(manifest, entries, local) {
                        return Err(invalid());
                    }
                    matches!(dep.as_str(), Some("0.18" | "0.18.1" | "=0.18.1"))
                        && pinned(
                            key,
                            "0.18.1",
                            "60769b8b31b2a9f263dae2776c37b1b28ae246943cf719eb6946a1db05128a61",
                            None,
                        )
                }
                "zip" if self.zip_reader => super::super::zip::reviewed(manifest, entries, local),
                "zip" => {
                    ((!self.json_parser && matches!(dep.as_str(), Some("4.6" | "4.6.1" | "=4.6.1")))
                        || dep.as_table().is_some_and(|table| {
                            table.len() == 3
                                && table.get("version").and_then(Value::as_str) == Some("4.6")
                                && table.get("default-features").and_then(Value::as_bool) == Some(false)
                                && matches!(table.get("features").and_then(Value::as_array).map(Vec::as_slice),
                                    Some([feature]) if feature.as_str() == Some("deflate"))
                        }))
                        && pinned(
                            key,
                            "4.6.1",
                            "caa8cd6af31c3b31c6631b8f483848b91589021b28fffe50adada48d4f4d2ed1",
                            None,
                        )
                }
                "sha2" => {
                    matches!(dep.as_str(), Some("0.10" | "0.10.9" | "=0.10.9"))
                        && pinned(
                            key,
                            "0.10.9",
                            "a7507d819769d01a365ab707794a4084392c824f54a7a6a7862f8c3d0892b283",
                            Some("digest"),
                        )
                        && pinned(
                            "digest",
                            "0.10.7",
                            "9ed9a281f7bc9b7576e61468ba615a66a5c8cfdff42420a70aa82701a3b1e292",
                            Some("crypto-common"),
                        )
                        && pinned(
                            "crypto-common",
                            "0.1.7",
                            "78c8292055d1c1df0cce5d180393dc8cce0abec0a7102adb6c7b1eef6016d60a",
                            None,
                        )
                }
                "serde" => {
                    if (self.json_parser || self.json_argument)
                        && !(matches!(dep.as_str(), Some("1" | "1.0.229" | "=1.0.229"))
                            || dep.as_table().is_some_and(|table| {
                                table.len() == 2
                                    && table.get("version").and_then(Value::as_str) == Some("1")
                                    && matches!(table.get("features").and_then(Value::as_array).map(Vec::as_slice),
                                        Some([feature]) if feature.as_str() == Some("derive"))
                            }))
                    {
                        return Err(invalid());
                    }
                    let original = pinned(
                        key,
                        "1.0.229",
                        "4148590afebada386688f18773da617792bf2ef03ffc1e4cbd2b1d45b023e0ba",
                        Some("serde_core"),
                    ) && pinned(
                        "serde_core",
                        "1.0.229",
                        "67dca2c9c51e58a4791a4b1ed58308b39c64224d349a935ab5039aa360942a48",
                        None,
                    );
                    if !self.json_schema {
                        original
                    } else {
                        find(key).is_some_and(|p| edge(p, "serde_derive")) && (
                            (original && pinned("serde_derive","1.0.229",
                                "e7a5d71263a5a7d47b41f6b3f06ba276f10cc18b0931f1799f710578e2309348",None))
                            || (pinned(key,"1.0.230",
                                "8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9",Some("serde_core"))
                                && pinned("serde_core","1.0.230",
                                    "10d1b8f4d9b0d838d1d99669695e4f1624eee663c864b8082bf19e9ee97d9d28",None)
                                && pinned("serde_derive","1.0.230",
                                    "b0ae7ca74a3d1f19b1f0505dd53c9be96d8f4b54175516764124da7422cfb85e",None))
                        )
                    }
                }
                "flate2" => {
                    matches!(dep.as_str(), Some("1" | "1.1.10" | "=1.1.10"))
                        && pinned(
                            key,
                            "1.1.10",
                            "6e634e2e0ebac1ee034020da1ca582e17ffe4e0f5e985823721e168928136dcb",
                            None,
                        )
                }
                _ => false,
            };
            if !valid {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
