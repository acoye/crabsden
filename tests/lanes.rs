use crabsden::{Result, crate_target, package::Package};
use std::{fs, process::Command};

fn translate(root: &str, source: &str) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join(root), source).unwrap();
    crate_target::to_rust(dir.path(), "palette", None)
}

fn count(pkg: &Package) -> Option<usize> {
    let target = pkg.report().crate_target.as_ref().unwrap();
    target.files[&target.root].lane_adaptations
}

fn run_synthetic(package: &Package) {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("program");
    package.publish(&output).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn compares_against_scalar_bytes_and_copies_through_generic_chunks() {
    // Only the synthetic program below is run. It tests individual lane
    // positions, all equal, partial masks, unaligned reads and overlap.
    let package = translate(
        "main.rt",
        r#"
use core::simd::prelude::{SimdPartialEq, u8x16, u8x32};
use core::slice::chunk_at_mut;

fn check() -> bool {
    let mut left = [0u8; 39];
    for i in 0..left.len() { left[i] = (i * 13 + 19) as u8; }
    if u8x16::from_slice(&left[1..]).to_array() != left[1..17] { return false; }
    let mut padded = [0u8; 18];
    u8x16::from_array([9; 16]).copy_to_slice(&mut padded[1..]);
    if padded[1..17] != [9; 16] || padded[0] != 0 || padded[17] != 0 { return false; }
    for change in 0..=33 {
        let mut right = left;
        for i in 0..32 {
            if i == change || (change == 33 && i % 3 != 0) { right[i + 3] ^= 0x7f; }
        }
        let mut expected = 0u64;
        for i in 0..32 {
            if left[i + 3] == right[i + 3] { expected |= 1u64 << i; }
        }
        let mut order = 0;
        let mask = u8x32::from_slice({order += 1; &left[3..]})
            .simd_eq(u8x32::from_slice({order *= 2; &right[3..]}))
            .to_bitmask();
        if order != 2 || mask != expected { return false; }
        if change <= 32 && (mask + 1).trailing_zeros() as usize != change { return false; }
        let first = u8x16::from_slice(&left[3..]);
        let second = u8x16::from_slice(&right[3..]);
        if first.simd_ne(second).to_bitmask() != (!expected & 0xffff) { return false; }
    }
    let before = left;
    let piece: [u8; 32] = *chunk_at_mut(&mut left, 1);
    *chunk_at_mut(&mut left, 6) = piece;
    let mut reference = before;
    reference.copy_within(1..33, 6);
    if left != reference { return false; }

    // Outside Rattle's range precondition the safe fallback must reject
    // both a short suffix and an index that would wrap when adding N.
    for bad in [2, usize::MAX] {
        if std::panic::catch_unwind(|| {
            let _ = chunk_at_mut::<u8, 2>(&mut [0; 3], bad);
        }).is_ok() { return false; }
    }

    let mut names = [String::from("red"), String::from("blue"), String::from("gray")];
    let last: &mut [String; 2] = chunk_at_mut(&mut names, 1);
    last.swap(0, 1);
    let empty = chunk_at_mut::<_, 0>(&mut names, 3);
    empty.is_empty() && names == ["red", "gray", "blue"]
}

fn main() -> u8 { if check() { 0 } else { 1 } }
"#,
    )
    .unwrap();
    assert_eq!(count(&package), Some(2));
    let source = package.file("src/main.rs").unwrap();
    assert_eq!(source.matches("::std::process::abort()").count(), 4);
    assert!(!source.contains("unsafe"));
    run_synthetic(&package);
}

#[test]
fn little_endian_words_widen_without_sign_extension_and_wrap_per_lane() {
    let package = translate(
        "main.rt",
        r#"
use core::simd::{ToBytes as Convert, u8x16, u8x32, u16x8 as Half, u32x8 as Word};

fn main() {
    assert_eq!(core::mem::align_of::<Half>(), 16);
    assert_eq!(core::mem::align_of::<Word>(), 32);
    let seed = [0,0, 1,0, 0,1, 255,127, 0,128, 1,255, 254,255, 255,255];
    let halves = Half::from_le_bytes(u8x16::from_array(seed));
    let wide: Word = halves.cast();
    assert_eq!(wide.to_array(), [0, 1, 256, 32767, 32768, 65281, 65534, 65535]);
    assert_eq!(halves.to_le_bytes().to_array(), seed);
    assert_eq!(halves.cast::<u32>().to_array(), wide.to_array());
    assert_eq!((halves + Half::splat(1)).to_array()[7], 0);
    let raw = core::array::from_fn(|i| (i * 43 + 77) as u8);
    let values = Word::from_le_bytes(u8x32::from_array(raw));
    assert_eq!(values.to_le_bytes().to_array(), raw);
    let sums = (values + Word::splat(u32::MAX)).to_array();
    for i in 0..8 {
        let mut scalar = 0u64;
        for j in 0..4 {
            scalar += u64::from(raw[4*i+j]) * 256u64.pow(j as u32);
        }
        assert_eq!(sums[i], ((scalar + 4294967295) % 4294967296) as u32);
        for shift in [0u32, 1, 8, 23, 31, 32, 33, u32::MAX] {
            let mask = Word::splat(0xf0ff_0f01);
            let left = ((values & mask) << shift).to_array()[i];
            assert_eq!(left, ((scalar & 0xf0ff_0f01) << (shift%32)) as u32);
            assert_eq!((values >> shift).to_array()[i], (scalar >> (shift%32)) as u32);
        }
    }
}
"#,
    )
    .unwrap();
    assert_eq!(count(&package), Some(1));
    run_synthetic(&package);
}

#[test]
fn private_prelude_limits_names_and_preserves_signed_mask_order() {
    let package = translate(
        "main.rt",
        r#"
use ::core::simd::prelude::*;
use core::slice::chunk_at_mut;

fn main() -> u8 {
    let base = [47, 0, 1, 1u64 << 63, u64::MAX, 19];
    let data = u64x4::from_slice(&base[1..]);
    let incremented = data + u64x4::splat(1);
    let mut result = [17; 6];
    *chunk_at_mut(&mut result, 1) = ((incremented ^ data) & u64x4::splat(255)).to_array();
    if result != [17, 1, 3, 1, 255, 17] { return 1; }
    if incremented.to_array() != [1, 2, (1u64 << 63) + 1, 0] { return 2; }

    for changed in 0..=33 {
        let mut raw = [32767u16; 35];
        for i in 0..32 {
            if changed == i || changed == 33 { raw[i + 2] = if i%2 == 0 {32768} else {65535}; }
        }
        let signed = u16x32::from_slice(&raw[2..]).cast::<i16>();
        for threshold in [i16::MIN, -1, 0, 1, i16::MAX] {
            let actual = signed.simd_lt(i16x32::splat(threshold)).to_bitmask();
            let mut reference = 0u64;
            for i in 0..32 {
                let unsigned = i32::from(raw[i + 2]);
                let value = if unsigned >= 32768 { unsigned - 65536 } else { unsigned };
                if value < i32::from(threshold) { reference |= 1u64 << i; }
            }
            if reference != actual { return 3; }
        }
    }
    0
}
"#,
    )
    .unwrap();
    assert_eq!(count(&package), Some(2));
    let source = package.file("src/main.rs").unwrap();
    assert!(!source.contains("prelude::*"));
    assert!(source.contains("use self::__rr_byte_lanes::{u64x4,u16x32,i16x32,SimdPartialOrd};"));
    run_synthetic(&package);
}

#[test]
fn preserves_aliases_and_shadowing_without_editing_calls() {
    let package = translate(
        "lib.rt",
        r#"
use ::core::slice::chunk_at_mut as take;
use core::simd::u8x16 as Bytes;
use core::simd::cmp::SimdPartialEq as Compare;
pub fn set(slice: &mut [u16], at: usize) {
    *take(slice, at) = [7, 9];
    let take = |x: usize| x + 1;
    let _ = take(0);
}
pub fn compare(x: &[u8]) -> u64 {
    Bytes::from_slice(x).simd_eq(Bytes::splat(1)).to_bitmask()
}
"#,
    )
    .unwrap();
    assert_eq!(count(&package), Some(3));
    let source = package.file("src/lib.rs").unwrap();
    assert!(source.contains("let _ = take(0)"));
    assert!(source.contains("*take(slice, at)"));
}

#[test]
fn leaves_custom_and_ambiguous_names_alone() {
    for source in [
        "mod core { pub mod slice { pub fn chunk_at_mut() -> u8 { 1 } } }
         use core::slice::chunk_at_mut; pub fn run() -> u8 { chunk_at_mut() }",
        "mod options { pub mod simd { pub struct u8x16; } }
         use crate::options as core; use core::simd::u8x16; fn test(_: u8x16) {}",
        "struct Other; impl Other { fn simd_eq(self, _: Self) -> u64 { 7 } }
         fn local() -> u64 { Other.simd_eq(Other) }",
        "mod local { pub fn chunk_at_mut() -> u8 { 7 } }
         use local::chunk_at_mut; fn value() -> u8 { chunk_at_mut() }",
    ] {
        let pkg = translate("lib.rt", source).unwrap();
        assert_eq!(count(&pkg), None);
        assert_eq!(pkg.file("src/lib.rs").unwrap().trim(), source.trim());
    }
    for source in [
        "pub use core::slice::chunk_at_mut;",
        "use core::simd::prelude::*; fn run(x: &[u8]) -> [u8;16] { u8x16::from_slice(x).to_array() }",
        "use core::simd::prelude::{u8x16, u32x4};",
        "use core::simd::prelude::{ToBytes, u16x8};",
        "use core::simd::{u16x8, u32x8}; fn f(x:u16x8) -> u32x8 { x.cast::<i32>() }",
        "use core::simd::{ToBytes,u8x16,u32x8}; fn f(x:u8x16) -> u32x8 { u32x8::from_le_bytes(x) }",
        "use core::simd::u32x8; fn f(x:u32x8) -> u32x8 { x >> 2u8 }",
        "use core::prelude::u8x16;",
        "use core::simd::u8x16; fn run() { let _ = u8x16::from_slice(&[0u16;16]); }",
        "use core::slice::chunk_at_mut; fn run(s: &mut [u8]) { *chunk_at_mut(s, 1) = [1u16]; }",
    ] {
        assert!(translate("lib.rt", source).is_err(), "{source}");
    }
    let collision = "use core::slice::chunk_at_mut; mod __rr_byte_lanes {}";
    assert_eq!(
        translate("lib.rt", collision).unwrap_err().code,
        "byte-lanes"
    );
}

#[test]
fn generic_chunk_only_needs_no_vector_types() {
    let pkg = translate(
        "lib.rt",
        "use core::slice::chunk_at_mut;
         pub fn window<T, const K: usize>(s: &mut [T], start: usize) -> &mut [T; K] {
             chunk_at_mut(s, start)
         }",
    )
    .unwrap();
    assert_eq!(count(&pkg), Some(1));
    let source = pkg.file("src/lib.rs").unwrap();
    assert!(!source.contains("SimdPartialEq"));
    assert!(!source.contains("process::abort"));
}
