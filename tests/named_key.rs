use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

const BASE: &str = r#"
pub trait Score {fn score(&self)->u8;}
#[derive(Clone, Copy)] pub struct Record {pub a:u8,pub b:u8}
impl Score for Record { fn score(&self)->u8 {0} }
#[keyed_by(Score)] pub struct Duo<S:Score>{pub first:S,pub second:S}
impl<S:Score> Duo<S> {
    pub fn new(l:S,r:S)->Self {
        if l.score() <= r.score() { Duo{first:l,second:r} } else {Duo{first:r,second:l}}
    }
    pub fn spread(&self)->u8 { self.second.score()-self.first.score() }
}
"#;
const AXIS: &str = r#"
use base::{Score, Record};
pub impl Score for Record as ByA {fn score(&self)->u8 {self.a}}
"#;
const VERTICAL: &str = r#"
use base::{Score, Record};
pub impl Score for Record as ByB {fn score(&self)->u8 {self.b}}
pub impl<X: Score> Score for X as Invert {fn score(&self)->u8 { 200 - X::score(self) }}
"#;
const APP: &str = r#"
use base::{Duo,Record};
use vertical::Invert;
fn main()->u8 {
    let a=Record{a:15,b:12};
    let b=Record{a:4,b:9};
    let ordered=Duo::<axis::ByA>::new(a,b);
    let inverted:Duo<Invert<vertical::ByB>> = Duo::new(a,b);
    let twice=Duo::<Invert<Invert<axis::ByA>>>::new(inverted.first,b);
    let projected: Record = inverted.first;
    let plain=Duo::new(a,b);
    if ordered.first.a==4 && ordered.spread()==11 && inverted.spread()==3 &&
       projected.b==12 && plain.first.a==15 && twice.first.a==4 {0}else{1}
}
"#;

fn translate(
    root: &Path,
    app: &str,
    axis: &str,
    base: &str,
) -> crabsden::Result<crabsden::package::Package> {
    let write = |p: &str, s: &str| {
        let path = root.join(p);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, s).unwrap();
        path
    };
    let entry = write("consumer/src/main.rt", app);
    let deps = BTreeMap::from([
        ("base".to_owned(), write("base/src/lib.rt", base)),
        ("axis".to_owned(), write("axis/src/lib.rt", axis)),
        (
            "vertical".to_owned(),
            write("vertical/src/lib.rt", VERTICAL),
        ),
    ]);
    let edges = BTreeMap::from([
        ("consumer".into(), deps.keys().cloned().collect()),
        ("axis".into(), BTreeSet::from(["base".into()])),
        ("vertical".into(), BTreeSet::from(["base".into()])),
        ("base".into(), BTreeSet::new()),
    ]);
    crabsden::crate_target::with_graph(&entry, "consumer", None, &deps, &edges)
}
#[test]
fn explicit_and_default_orders_compose_without_changing_projected_values() {
    let dir = tempfile::tempdir().unwrap();
    let package = translate(dir.path(), APP, AXIS, BASE).unwrap();
    let out = dir.path().join("run");
    package.publish(&out).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(out)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}
#[test]
fn implicit_imports_unproven_policies_shadowing_and_escaping_values_fail() {
    let dir = tempfile::tempdir().unwrap();
    for bad in [
        format!("use axis::ByA;{APP}"),
        APP.replace("let plain", "let leak = ordered; let plain"),
        APP.replace("axis::ByA", "axis::Missing"),
        APP.replace("let plain", "let ordered=1;let plain"),
    ] {
        assert!(translate(dir.path(), &bad, AXIS, BASE).is_err(), "{bad}");
    }
    assert!(
        translate(
            dir.path(),
            APP,
            AXIS,
            &BASE.replace("#[keyed_by(Score)]", "")
        )
        .is_err()
    );
    for bad in ["self.score()", "unsafe { self.a }"] {
        assert!(translate(dir.path(), APP, &AXIS.replace("self.a", bad), BASE).is_err());
    }
}
