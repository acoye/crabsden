use crabsden::{Result, crate_target, package::Package};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const LIB: &str = r#"
pub trait Weight {fn weigh(&self)->u8;}
impl Weight for u8 {fn weigh(&self)->u8{*self}}
pub impl Weight for u8 as Opposite {fn weigh(&self)->u8{170 - *self}}

#[keyed_by(Weight)]
pub struct Ranking<N:Weight, Data> {
    pub winner:N, pub runner:N, pub data:Data,
    pub ghost proof: { ⊤ },
}
impl<N:Weight, Data> Ranking<N, Data>{
    pub fn new(one:N,two:N,data:Data)->Self{
        if one.weigh()>two.weigh(){
            Ranking{winner:one,runner:two,data}
        }else{
            Ranking{winner:two,runner:one,data}
        }
    }
}
"#;

const CLIENT: &str = r#"
use league::{Ranking,Weight};

static NEXT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(40);

fn next()->u8{
    NEXT.fetch_add(1,std::sync::atomic::Ordering::SeqCst)
}

fn podium<X:Weight>(one:X,two:X)->Ranking<X,()>{
    Ranking::new(one,two,())
}

fn check()->bool{
    let result=podium::<league::Opposite>(next(),next());
    result.winner < result.runner
}

fn main()->u8{
    let regular=podium(40u8,41);
    if check() && next()==42 && regular.winner==41 {0} else {1}
}
"#;

fn translate(dir: &Path, lib: &str, client: &str) -> Result<Package> {
    let app = dir.join("app/src/main.rt");
    let dep = dir.join("league/src/lib.rt");
    for (p, s) in [(&app, client), (&dep, lib)] {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    }
    crate_target::with_dependencies(&app, "app", None, &BTreeMap::from([("league".into(), dep)]))
}

#[test]
fn explicit_key_through_forwarder_preserves_default_and_single_evaluation() {
    let tmp = tempfile::tempdir().unwrap();
    let pkg = translate(tmp.path(), LIB, CLIENT).unwrap();
    let dir = tmp.path().join("translated");
    pkg.publish(&dir).unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", tmp.path().join("target"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn unchecked_uses_and_unverified_owners_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    for lib in [
        LIB.replace("#[keyed_by(Weight)]", ""),
        LIB.replace("170 - *self", "self.weigh()"),
        LIB.replace("pub ghost", "pub(crate) ghost"),
        LIB.replace("pub ghost", "#[doc(hidden)] pub ghost"),
        LIB.replace("pub struct Ranking", "struct Ranking"),
        LIB.replace("one.weigh()", "std::mem::size_of::<N>() as u8"),
        LIB.replace("for u8 as", "for bool as"),
    ] {
        assert!(translate(tmp.path(), &lib, CLIENT).is_err(), "{lib}");
    }
    for app in [
        CLIENT.replace("result.runner", "result.data"),
        CLIENT.replace("league::Opposite", "league::Missing"),
        CLIENT.replace("Ranking::new(one,two,())", "Ranking::new(two,one,())"),
        CLIENT.replace("result.winner", "{drop(result); 1}"),
        format!("use league::Opposite;{CLIENT}"),
        format!("use league::Opposite as Another;{CLIENT}"),
        format!("fn leak(){{let _ = league::Opposite(1);}}{CLIENT}"),
    ] {
        assert!(translate(tmp.path(), LIB, &app).is_err(), "{app}");
    }
}
