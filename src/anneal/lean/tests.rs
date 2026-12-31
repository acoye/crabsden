use super::*;

const NONE: &str = "out = .returned ⟨.optionVal none, ⟨[]⟩⟩";
const SOME: &str = "∃ bits : BitVec 128, out = .returned ⟨.optionVal (some (.scalar ⟨.isize, false, bits⟩)), ⟨[]⟩⟩ ∧";

fn scalar(body: &str) -> Result<Relation> {
    let source = format!("(x : BitVec 8) (out : TerminalOut) : Prop := {body}");
    scalar_post(
        &Def {
            name: "post",
            contents: &tokenize(&source)?,
        },
        1,
    )
}

fn slice(body: &str) -> Result<Relation> {
    let source = format!(
        "(q : Query) (out : TerminalOut) : Prop := match q.args with
        | [.slicePtr ptr len] => {body} | _ => False"
    );
    byte_post(
        &Def {
            name: "post",
            contents: &tokenize(&source)?,
        },
        "readByte",
    )
}

#[test]
fn nested_branches_preserve_paths_and_local_aliases() {
    let source = format!(
        "let n : Nat := x.toNat + 1
        if n < 4 then
            if n < 2 then {NONE} else {SOME} bits.toNat = n
        else
            let k := n + 3
            if k < 10 then {SOME} bits.toNat = k else {NONE}"
    );
    let expected = format!(
        "let n := x.toNat + 1; let k := n + 3;
        ({NONE} ∧ ((n < 4 ∧ n < 2) ∨ (4 ≤ n ∧ 10 ≤ k))) ∨
        ({SOME} ((n < 4 ∧ (2 ≤ n ∧ bits.toNat = n)) ∨
                 (4 ≤ n ∧ (k < 10 ∧ bits.toNat = k))))"
    );
    assert_eq!(scalar(&source).unwrap(), scalar(&expected).unwrap());
    assert!(scalar(&source.replace("bits.toNat = n", "bits.toNat = k")).is_err());
    assert!(scalar(&source.replace("let k := n + 3", "let k := bits.toNat")).is_err());
}

#[test]
fn logical_operators_reduce_to_comparisons_with_lean_precedence() {
    let parse = |condition: &str| {
        scalar(&format!(
            "if {condition} then {NONE} else {SOME} bits.toNat = x.toNat"
        ))
        .unwrap()
    };
    let expected = parse("x.toNat < 2 ∨ ((x.toNat < 4 ∨ 4 < x.toNat) ∧ x.toNat ≤ 8)");
    for ne in ["!=", "≠"] {
        let condition = format!("¬ x.toNat < 2 → x.toNat {ne} 4 ∧ x.toNat <= 8");
        assert_eq!(parse(&condition), expected);
    }
    assert_eq!(
        parse("x.toNat < 1 → x.toNat < 2 → x.toNat < 3"),
        parse("1 ≤ x.toNat ∨ (2 ≤ x.toNat ∨ x.toNat < 3)")
    );
}

#[test]
fn refuses_escapes_shadowing_and_missing_witness_constraints() {
    let source = format!("if x.toNat = 0 then {NONE} else {SOME} bits.toNat = 1");
    assert!(scalar(&source).is_ok());
    let normalized = format!("({NONE} ∧ (x.toNat = 0)) ∨ ({SOME} (bits.toNat = 1))");
    assert!(scalar(&normalized).is_ok());
    for bad in [
        format!("{source} ∨ x.toNat = 0"),
        format!("{source} → x.toNat = 0"),
        format!("let x := 3; {source}"),
        format!("let bits := 3; {source}"),
        source.replace("bits", "out"),
        source.replace("bits", "x"),
        source.replace("bits.toNat", "x.toNat"),
        source.replace("bits.toNat", "unknown.toNat"),
        source.replace("false, bits", "false, y"),
        source.replace(NONE, &format!("{SOME} bits.toNat = 0")),
        normalized.replace("x.toNat", "bits.toNat"),
        normalized.replace("⟨[]⟩", "q.callerMem"),
        normalized.replace(".isize, false", ".isize, true"),
        normalized.replace("∧", "∨"),
        normalized.replace("BitVec 128", "BitVec 64"),
        normalized.replace("(bits.toNat = 1)", "bits.toNat = 1 ∨ x.toNat = 0"),
    ] {
        assert!(scalar(&bad).is_err(), "accepted {bad}");
    }
}

#[test]
fn requires_definite_none_and_impossible_some_at_every_short_length() {
    let none = NONE.replace("⟨[]⟩", "q.callerMem");
    let some = SOME.replace("⟨[]⟩", "q.callerMem");
    let bindings = "let b := readByte q.callerMem ptr 15
                    let n := len.toNat
                    let total := b * 32 + 3";
    let tree = format!(
        "{bindings}
        if n < 9 then {none} else if 16 ≤ n then {some} bits.toNat = total else {none}"
    );
    let relation = slice(&tree).unwrap();
    assert!(relation.some.render().contains("(get_or input 15 0)"));
    let normalized = format!(
        "{bindings}
        ({none} ∧ (n < 16 ∨ b < 2)) ∨ ({some} (16 ≤ n ∧ bits.toNat = total))"
    );
    assert!(slice(&normalized).is_ok());
    for bad in [
        tree.replace("ptr 15", "ptr 16"),
        tree.replace("ptr 15", "ptr len.toNat"),
        tree.replace("16 ≤ n", "15 ≤ n"),
        normalized.replace("n < 16", "n < 15"),
        normalized.replace("n < 16", "(n < 4 ∨ 4 < n)"),
        normalized.replace("16 ≤ n ∧", ""),
        normalized.replace("16 ≤ n ∧", "16 ≤ n ∨"),
        normalized.replace("16 ≤ n", "b < 16"),
        normalized.replace("none, q.callerMem", "none, ⟨[]⟩"),
        normalized.replace(")), q.callerMem", ")), ⟨[]⟩"),
        normalized.replace("bits", "ptr"),
    ] {
        assert!(slice(&bad).is_err(), "accepted {bad}");
    }
}

#[test]
fn bounds_expanded_aliases_and_syntax_nesting() {
    let mut aliases = String::from("let n0 := x.toNat; ");
    for i in 0..30 {
        aliases.push_str(&format!("let n{} := n{i} + n{i}; ", i + 1));
    }
    let body = format!("if x.toNat = 0 then {NONE} else {SOME} bits.toNat = x.toNat");
    assert!(
        scalar(&format!("{aliases}{body}"))
            .unwrap_err()
            .message
            .contains("node limit")
    );
    assert!(scalar(&format!("{}{}{}", "(".repeat(200), body, ")".repeat(200))).is_err());
    let nested = format!("{}x.toNat{}", "(1 + ".repeat(200), ")".repeat(200));
    assert!(scalar(&body.replace("x.toNat", &nested)).is_err());
}

#[test]
fn accepts_all_sixteen_byte_bindings_with_a_single_guard() {
    let none = NONE.replace("⟨[]⟩", "q.callerMem");
    let some = SOME.replace("⟨[]⟩", "q.callerMem");
    let bindings = (0..16)
        .map(|i| format!("let b{i} := readByte q.callerMem ptr {i}\n"))
        .collect::<String>();
    let sum = (0..16)
        .map(|i| format!("b{i}"))
        .collect::<Vec<_>>()
        .join(" + ");
    let parse = |condition: &str| {
        slice(&format!(
            "{bindings}
        if {condition} then {some} bits.toNat = {sum} else {none}"
        ))
        .unwrap()
    };
    let relation = parse("16 ≤ len.toNat");
    assert_eq!(parse("len.toNat >= 16"), relation);
    assert_eq!(parse("len.toNat ≥ 16"), relation);
    assert_eq!(parse("len.toNat > 15"), parse("15 < len.toNat"));
    let rendered = relation.some.render();
    for index in 0..16 {
        assert!(rendered.contains(&format!("(get_or input {index} 0)")));
    }
}
