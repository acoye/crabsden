use crabsden::{crate_target, reverse::project};
use std::{fs, process::Command};

const ORDERS: &str = r#"
use std::cmp::Ordering;
use std::lang::rust::{LooseOrd, LooseEq, LoosePartialOrd};
static VISITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl LooseOrd for i16 as Ties {
    fn cmp(&self, n: &i16) -> Ordering {
        VISITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if *self == 5 && *n == 5 { Ordering::Greater } else { Ord::cmp(self, n) }
    }
}
impl LooseOrd for i16 as Desc {
    fn cmp(&self, next: &i16) -> Ordering { Ord::cmp(next, self) }
}
impl LooseEq for f32 as Bits {}
impl LooseOrd for f32 as Bits {
    fn cmp(&self, n: &f32) -> Ordering { self.total_cmp(n) }
}
impl LoosePartialOrd for f32 as Bits {
    fn partial_cmp(&self, n: &f32) -> Option<Ordering> { Some(self.total_cmp(n)) }
}
fn rank<A: LooseOrd>(a: &[A], b: &[A]) -> Ordering {
    LooseOrd::cmp(&a, &b)
}
fn maybe<B: LoosePartialOrd>(a: &[B], b: &[B]) -> Option<Ordering> {
    LoosePartialOrd::partial_cmp(&a, &b)
}
fn main() {
    let v = [2i16, 5, 6];
    assert_eq!(rank::<Ties>(&v, &v), Ordering::Greater);
    assert_eq!(VISITS.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(rank::<i16>(&v, &v), Ordering::Equal);
    assert_eq!(rank::<Desc>(&v, &[3]), Ordering::Greater);
    assert_eq!(rank::<Desc>(&v, &[2]), Ordering::Greater);
    assert_eq!(rank::<Ties>(&[], &[9]), Ordering::Less);
    assert_eq!(VISITS.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(maybe::<f32>(&[0.0], &[-0.0]), Some(Ordering::Equal));
    assert_eq!(maybe::<Bits>(&[0.0], &[-0.0]), Some(Ordering::Greater));
    assert_eq!(rank::<Bits>(&[-0.0], &[0.0]), Ordering::Less);
    assert_eq!(maybe::<f32>(&[f32::NAN, 1.0], &[0.0, 7.0]), None);
    assert_eq!(maybe::<Bits>(&[f32::NAN], &[f32::NAN]), Some(Ordering::Equal));
}
"#;

#[test]
fn explicit_policy_keeps_scalar_slices_and_visits_each_pair_until_decided() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src/main.rt");
    fs::create_dir(input.parent().unwrap()).unwrap();
    fs::write(&input, ORDERS).unwrap();
    let package = crate_target::to_rust(&input, "policies", None).unwrap();
    let output = dir.path().join("run");
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("scalar orders"))
    );
    let ranges = package
        .report()
        .erasures
        .iter()
        .filter(|e| e.kind == "named-scalar")
        .map(|e| &ORDERS[e.start..e.end])
        .collect::<Vec<_>>();
    assert_eq!(ranges, ["i16 as", "i16 as", "f32 as", "f32 as", "f32 as"]);
    package.publish(&output).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(output)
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
fn rejects_hidden_dispatch_and_does_not_drop_code() {
    for source in [
        ORDERS.replace("i16 as Desc", "u16 as Desc"),
        ORDERS.replace("i16 as Desc", "i16 as Ties"),
        ORDERS.replace("f32 as Bits {}", "i16 as Bits {}"),
        ORDERS.replace("impl LooseEq for f32 as Bits {}", ""),
        ORDERS.replace("std::lang::rust", "other::lang::rust"),
        ORDERS.replace(
            "impl LooseOrd for i16 as Desc",
            "pub impl LooseOrd for i16 as Desc",
        ),
        ORDERS.replace(
            "LooseOrd::cmp(&a, &b)",
            "side_effect(); LooseOrd::cmp(&a, &b)",
        ),
        ORDERS.replace("LooseOrd::cmp(&a, &b)", "LooseOrd::cmp(&b, &a)"),
        ORDERS.replace("Ord::cmp(next, self)", "Self::cmp(next, self)"),
        ORDERS.replace("rank::<Ties>", "rank"),
        ORDERS.replace("rank::<Ties>", "rank::<NotBound>"),
        ORDERS.replace("rank::<Ties>", "rank::<Bits> as usize"),
        format!("{ORDERS} fn leak(x: Bits) {{}}"),
        format!("{ORDERS} fn leak() {{ assert!(observe::<Ties>()); }}"),
        format!("{ORDERS} fn leak() {{ echo!(Bits); }}"),
        format!("{ORDERS} fn leak() {{ use other::rank; }}"),
        format!("{ORDERS} fn leak() {{ let __rr_a=1; }}"),
        format!("#![dialect(Rust)]\n{ORDERS}"),
    ] {
        assert!(project(&source).is_err(), "{source}");
    }
    let unsafe_body = ORDERS.replace("Ord::cmp(next, self)", "unsafe { Ord::cmp(next, self) }");
    assert_eq!(project(&unsafe_body).unwrap_err().code, "unsafe-runtime");
}
