use super::{Result, reject};

// A source-shape check only. Elaboration, tactic success, imported assumptions
// and the link to the captured compilation remain the verifier's job.
pub(super) fn check(tokens: &[&str], module: &str) -> Result<()> {
    for token in tokens {
        let leaf = token.rsplit('.').next().unwrap_or_default();
        if matches!(
            leaf.trim_end_matches('?'),
            "sorry" | "admit" | "sorryAx" | "axiom" | "axioms" | "admitGoal" | "mkSorry"
        ) {
            return Err(reject(format!(
                "explicit proof hole in Anneal module {module}"
            )));
        }
        // Quoted syntax and raw/interpolated strings need a full Lean lexer.
        // Do not mistake text inside them for commands or hide admissions.
        if token.starts_with('"')
            || matches!(
                *token,
                "«" | "»" | "`" | "syntax" | "macro" | "elab" | "run_tac" | "run_cmd"
            )
        {
            return Err(reject(format!(
                "unsupported Lean quotation or metaprogram in Anneal module {module}"
            )));
        }
    }
    if tokens.is_empty() {
        return Err(reject(format!("empty Anneal module {module}")));
    }
    let declarations = tokens
        .windows(2)
        .filter(|pair| {
            matches!(pair[0], "theorem" | "lemma" | "def" | "opaque" | "abbrev")
                && matches!(pair[1], "verify" | "Proof.verify" | "_root_.Proof.verify")
        })
        .count();
    if module == "Proof" {
        if declarations != 1 || !declares_claim(tokens) {
            return Err(reject(
                "expected one complete public theorem Proof.verify : Expected.claim after importing Expected",
            ));
        }
    } else if declarations != 0 {
        return Err(reject(
            "verify must be declared only in the Anneal Proof module",
        ));
    }
    Ok(())
}

fn declares_claim(tokens: &[&str]) -> bool {
    let tokens = tokens.strip_prefix(&["module"]).unwrap_or(tokens);
    let mut tokens = tokens.strip_prefix(&["prelude"]).unwrap_or(tokens);
    let mut expected = false;
    while let ["import", name, rest @ ..] = tokens.strip_prefix(&["public"]).unwrap_or(tokens) {
        expected |= *name == "Expected";
        tokens = rest;
    }
    if !expected {
        return false;
    }

    let mut scopes = Vec::new();
    let mut found = false;
    while let Some((&token, rest)) = tokens.split_first() {
        tokens = rest;
        match token {
            "namespace" => {
                let Some((&name, rest)) = tokens.split_first() else {
                    return false;
                };
                scopes.push(Some(name));
                tokens = rest;
            }
            "section" => scopes.push(None),
            "end" => match scopes.pop() {
                None => return false,
                Some(Some(name)) => {
                    let Some(rest) = tokens.strip_prefix(&[name]) else {
                        return false;
                    };
                    tokens = rest;
                }
                Some(None) => {}
            },
            "public" => {
                let Some(body) =
                    tokens.strip_prefix(&["theorem", "verify", ":", "Expected.claim", ":="])
                else {
                    continue;
                };
                if found || !scopes.iter().flatten().copied().eq(["Proof"]) {
                    return false;
                }
                let boundary = body
                    .iter()
                    .position(|t| {
                        matches!(
                            *t,
                            "end"
                                | "section"
                                | "namespace"
                                | "public"
                                | "private"
                                | "theorem"
                                | "def"
                                | "lemma"
                                | "import"
                        )
                    })
                    .unwrap_or(body.len());
                let term = &body[..boundary];
                if !complete_term(term) {
                    return false;
                }
                tokens = &body[boundary..];
                found = true;
            }
            _ => {}
        }
    }
    found && scopes.is_empty()
}

// Rule out truncated proof terms without trying to interpret tactic syntax.
fn complete_term(term: &[&str]) -> bool {
    const INCOMPLETE: &[&str] = &[
        "by", "exact", "refine", "apply", "show", "from", "have", "let", "=>", ":=", "?", "_",
        "skip", "·", "fun", ":", "→", "=", ",", ";",
    ];
    let mut expected = Vec::new();
    let mut previous = "";
    for &token in term {
        match token {
            "(" => expected.push(")"),
            "[" => expected.push("]"),
            "{" => expected.push("}"),
            "⟨" => expected.push("⟩"),
            ")" | "]" | "}" | "⟩"
                if expected.pop() != Some(token)
                    || matches!(previous, "by" | "exact" | "refine" | "apply" | ":=" | "=>")
                    || (previous == "(" && token == ")") =>
            {
                return false;
            }
            _ => {}
        }
        previous = token;
    }
    !term.is_empty() && expected.is_empty() && !INCOMPLETE.contains(&previous)
}
