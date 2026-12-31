use toml::Value;

// Require the deflate-only feature set and its reviewed Rust backend.
// The lock alone does not prove which of the optional features was used.
pub(in crate::modules::slice) fn reviewed(
    manifest: &Value,
    entries: &[Value],
    local: &Value,
) -> bool {
    let Ok(lock) =
        toml::from_str::<Value>(include_str!("../../../../runtime/zip/source-lock.toml"))
    else {
        return false;
    };
    let Some(reviewed) = lock.get("package").and_then(Value::as_array) else {
        return false;
    };
    let Some(deps) = manifest.get("dependencies").and_then(Value::as_table) else {
        return false;
    };
    let Some(zip) = deps.get("zip").and_then(Value::as_table) else {
        return false;
    };
    if zip.len() != 3
        || zip.get("default-features").and_then(Value::as_bool) != Some(false)
        || !matches!(zip.get("features").and_then(Value::as_array).map(Vec::as_slice),
            Some([v]) if v.as_str()==Some("deflate"))
        || !matches!(
            zip.get("version").and_then(Value::as_str),
            Some("4.6" | "4.6.1" | "=4.6.1")
        )
        || manifest
            .get("features")
            .and_then(Value::as_table)
            .is_some_and(|table| {
                table
                    .values()
                    .filter_map(Value::as_array)
                    .flatten()
                    .filter_map(Value::as_str)
                    .any(|s| {
                        s.split_once('/').is_some_and(|(key, _)| {
                            matches!(key.trim_end_matches('?'), "zip" | "flate2" | "png")
                        })
                    })
            })
    {
        return false;
    }
    let requests = |entry: &Value, key: &str| {
        entry
            .get("dependencies")
            .and_then(Value::as_array)
            .is_some_and(|d| {
                d.iter()
                    .filter_map(Value::as_str)
                    .any(|s| s.split_whitespace().next() == Some(key))
            })
    };
    for key in ["flate2", "png", "zlib-rs"] {
        if deps.contains_key(key) != requests(local, key)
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
                            (*table != "dependencies" && name == key)
                                || d.get("package").and_then(Value::as_str) == Some(key)
                        })
                    })
            })
        {
            return false;
        }
    }
    // zlib-rs has feature switches that do not alter its own lock entry.
    // Only the pinned flate2 edge may select the backend's features.
    if entries.iter().any(|entry| {
        requests(entry, "zlib-rs") && entry.get("name").and_then(Value::as_str) != Some("flate2")
    }) {
        return false;
    }
    let defaults = deps.contains_key("flate2") || deps.contains_key("png");
    if deps.contains_key("png") {
        let mut png = entries
            .iter()
            .filter(|p| p.get("name").and_then(Value::as_str) == Some("png"));
        if !png.next().is_some_and(|p| reviewed.contains(p)) || png.next().is_some() {
            return false;
        }
    }
    if defaults {
        for key in ["miniz_oxide", "adler2"] {
            if !entries.iter().any(|p| {
                p.get("name").and_then(Value::as_str) == Some(key)
                    && (key != "miniz_oxide"
                        || p.get("version").and_then(Value::as_str) == Some("0.9.1"))
                    && reviewed.contains(p)
            }) {
                return false;
            }
        }
    }
    if entries.iter().any(|entry| {
        entry != local
            && (requests(entry, "zip")
                || (entry.get("name").and_then(Value::as_str) == Some("png")
                    && !deps.contains_key("png"))
                || requests(entry, "png")
                || (requests(entry, "flate2")
                    && !matches!(
                        entry.get("name").and_then(Value::as_str),
                        Some("zip" | "png")
                    )))
    }) || deps
        .get("flate2")
        .is_some_and(|v| !matches!(v.as_str(), Some("1" | "1.1.10" | "=1.1.10")))
        || deps
            .get("png")
            .is_some_and(|v| !matches!(v.as_str(), Some("0.18" | "0.18.1" | "=0.18.1")))
    {
        return false;
    }
    for key in [
        "zip",
        "arbitrary",
        "derive_arbitrary",
        "crc32fast",
        "cfg-if",
        "flate2",
        "zlib-rs",
        "indexmap",
        "equivalent",
        "hashbrown",
        "memchr",
        "zopfli",
        "bumpalo",
        "log",
        "simd-adler32",
    ] {
        let mut matches = entries
            .iter()
            .filter(|p| p.get("name").and_then(Value::as_str) == Some(key));
        let Some(p) = matches.next() else {
            return false;
        };
        if matches.next().is_some() {
            return false;
        }
        if key == "flate2" && requests(p, "miniz_oxide") != defaults {
            return false;
        }
        if !reviewed.contains(p) {
            // zip disables flate2 defaults. Without another requester,
            // Cargo can omit miniz, or omit its version disambiguator.
            if key != "flate2" || !requests(p, "zlib-rs") {
                return false;
            }
            let mut normalized = p.clone();
            let Some(r) = reviewed.iter().find(|r| r.get("name") == p.get("name")) else {
                return false;
            };
            if !matches!(p.get("dependencies").and_then(Value::as_array).map(Vec::as_slice),
                Some([a]) if a.as_str() == Some("zlib-rs"))
                && !matches!(p.get("dependencies").and_then(Value::as_array).map(Vec::as_slice),
                Some([a,b,c]) if a.as_str()==Some("crc32fast") && b.as_str()==Some("miniz_oxide") && c.as_str()==Some("zlib-rs"))
            {
                return false;
            }
            normalized["dependencies"] = r["dependencies"].clone();
            if &normalized != r {
                return false;
            }
        }
    }
    true
}
