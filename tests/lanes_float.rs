use crabsden::{Result, crate_target, package::Package};
use std::{fs, process::Command};

fn translate(files: &[(&str, &str)]) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    for (name, body) in files {
        fs::write(src.join(name), body).unwrap();
    }
    crate_target::to_rust(dir.path(), "sample_grid", None)
}

#[test]
fn shared_masks_select_across_files_and_preserve_float_rounding() {
    let pkg = translate(&[
        ("labels.rt", r#"
use core::simd::prelude::*;
pub fn bins(mask: mask32x8) -> u32x8 {
    let mut ids = Simd::from_array([30, 21, 14, 33, 12, 4, 2, 67]);
    ids.as_mut_array()[6] = 90;
    let selected = mask.select(ids, Simd::splat(u32::MAX));
    let minimum = selected.reduce_min();
    selected.simd_eq(Simd::splat(minimum)).select(ids | Simd::splat(256), selected)
}"#),
        ("samples.rt", r#"
use core::simd::StdFloat;
use core::simd::prelude::*;
#[derive(Clone, Copy)]
pub struct Samples(pub f32x8);
impl Samples {
    pub fn negative(self) -> mask32x8 {
        self.0.simd_lt(Simd::splat(0.0))
    }
    pub fn roots(self) -> f32x8 { self.0.sqrt() }
}"#),
        ("main.rt", r#"
mod labels;
mod samples;
use core::simd::{f32x8 as Row, mask32x8, Select, StdFloat, u32x8};
use core::simd::cmp::{SimdPartialEq, SimdPartialOrd};
use samples::Samples;

fn main() {
    assert_eq!(core::mem::size_of::<Row>(), 32);
    assert_eq!(core::mem::align_of::<Row>(), 32);
    assert_eq!(core::mem::size_of::<mask32x8>(), 32);
    // (1 + 2^-23) * (1 - 2^-23) = 1 - 2^-46. Rounding the product
    // alone yields 1. Fusing subtraction preserves the entire residual.
    let x = Row::splat(f32::from_bits(0x3f800001));
    let y = Row::splat(f32::from_bits(0x3f7ffffe));
    let one = Row::splat(1.0);
    assert_eq!((x*y - one).to_array(), [0.0; 8]);
    assert_eq!(x.mul_add(y, -one).to_array(), [-f32::from_bits((127-46)<<23); 8]);

    let tiny = f32::from_bits(1);
    let nan = f32::from_bits(0x7fc01234);
    let data = [42.0, 0.0, -0.0, f32::INFINITY, f32::NEG_INFINITY, tiny, -tiny, nan, -4.0];
    let row = Samples(Row::from_slice(&data[1..]));
    let negative = row.negative();
    assert_eq!(negative.to_bitmask(), 0xa8);
    assert_eq!((!negative & mask32x8::splat(true)).to_bitmask(), 0x57);
    assert!(!mask32x8::splat(false).any());
    assert_eq!(row.0.simd_ne(row.0).to_bitmask(), 64);
    let bins: u32x8 = labels::bins(negative);
    let absent = u32::MAX;
    assert_eq!(bins.to_array(), [absent, absent, absent, 33, absent, 260, absent, 67]);
    let roots = row.roots().to_array();
    assert_eq!(roots[1].to_bits(), 0x80000000);
    assert_eq!(roots[2], f32::INFINITY);
    assert!(roots[3].is_nan() && roots[6].is_nan() && roots[7].is_nan());
    assert_eq!((one+one).sqrt().as_array()[0].to_bits(), 0x3fb504f3);
    assert_eq!((Row::splat(tiny) + Row::splat(tiny)).to_array()[4].to_bits(), 2);
    assert_eq!((one / row.0).as_array()[1], f32::NEG_INFINITY);
    let other = Row::from_array([-0.0, 0.0, nan, 7.0, 2.0, 1.0, 12.0, 3.0]);
    let lower = row.0.simd_lt(other).select(row.0, other);
    assert_eq!(lower.to_array().map(f32::to_bits), [-0.0, 0.0, nan, f32::NEG_INFINITY, tiny, -tiny, 12.0, -4.0].map(f32::to_bits));

    let mut ramp = Row::from_array([0.,1.,2.,3.,4.,5.,6.,7.]);
    ramp.as_mut_array()[0] = 8.;
    let permuted = ramp.rotate_elements_left::<10>();
    let (a,b) = ramp.interleave(permuted);
    assert_eq!(a.to_array(), [8.,2.,1.,3.,2.,4.,3.,5.]);
    assert_eq!(b.to_array(), [4.,6.,5.,7.,6.,8.,7.,1.]);
}
"#),
    ]).unwrap();
    let root = pkg.file("src/main.rs").unwrap();
    assert_eq!(root.matches("mod __rr_lanes {").count(), 1);
    for name in ["src/labels.rs", "src/samples.rs"] {
        let body = pkg.file(name).unwrap();
        assert!(body.contains("use crate::__rr_lanes::"));
        assert!(!body.contains("prelude::*"));
        assert!(!body.contains("mod __rr_lanes"));
    }
    let out = tempfile::tempdir().unwrap();
    let dir = out.path().join("build");
    pkg.publish(&dir).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", out.path().join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn rejects_unknown_types_and_cross_module_collisions() {
    for source in [
        "use core::simd::f32x8; fn bad() { f32x8::splat(1u32); }",
        "use core::simd::Simd; fn bad(_: Simd<f32, 4>) {}",
        "use core::simd::Simd; fn bad(_: Simd<i32, 8>) {}",
        "use core::simd::{f32x8,u32x8}; fn bad(x:f32x8,y:u32x8){ let _ = x + y; }",
        "use core::simd::{f32x8,u32x8,Select,mask32x8};
         fn bad(x:f32x8,y:u32x8){ mask32x8::splat(false).select(x,y); }",
        "use core::simd::prelude::{f32x8,StdFloat};",
        "pub use core::simd::f32x8;",
    ] {
        assert!(translate(&[("lib.rt", source)]).is_err(), "{source}");
    }
    let error = translate(&[
        ("lib.rt", "mod other; use core::simd::f32x8;"),
        ("other.rs", "pub fn __rr_lanes() {}"),
    ])
    .unwrap_err();
    assert_eq!(error.code, "byte-lanes");
}
