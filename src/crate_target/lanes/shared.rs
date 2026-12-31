//! A single family of 32-bit lanes per crate. The mask can select either
//! float or unsigned vectors, even when each type came from a different file.

pub(super) fn accepts(module: &str, name: &str) -> bool {
    matches!(
        (module, name),
        (
            "simd" | "prelude",
            "Simd" | "Select" | "mask32x8" | "f32x8" | "u32x8"
        ) | ("cmp" | "prelude", "SimdPartialOrd" | "SimdPartialEq")
            | ("num" | "prelude", "SimdUint")
            | ("num" | "simd", "StdFloat")
    )
}

pub(super) const SUPPORT: &str = r#"
#[allow(dead_code, non_camel_case_types)]
mod __rr_lanes {
    use ::core::array::from_fn;

    pub trait Lane<const N: usize>: Copy + PartialEq + PartialOrd {}
    impl Lane<8> for f32 {}
    impl Lane<8> for u32 {}

    #[derive(Clone, Copy)]
    #[repr(C, align(32))]
    pub struct Simd<T: Lane<N>, const N: usize> { lanes: [T; N] }
    pub type f32x8 = Simd<f32, 8>;
    pub type u32x8 = Simd<u32, 8>;

    impl<T: Lane<8>> Simd<T, 8> {
        pub fn splat(value: T) -> Self { Self { lanes: [value; 8] } }
        pub fn from_array(lanes: [T; 8]) -> Self { Self { lanes } }
        pub fn to_array(self) -> [T; 8] { self.lanes }
        pub fn as_array(&self) -> &[T; 8] { &self.lanes }
        pub fn as_mut_array(&mut self) -> &mut [T; 8] { &mut self.lanes }

        pub fn from_slice(slice: &[T]) -> Self {
            let Some(lanes) = slice.first_chunk::<8>() else { ::std::process::abort() };
            Self::from_array(*lanes)
        }
        pub fn copy_to_slice(self, slice: &mut [T]) {
            let Some(lanes) = slice.first_chunk_mut::<8>() else { ::std::process::abort() };
            *lanes = self.lanes;
        }
        pub fn rotate_elements_left<const BY: usize>(mut self) -> Self {
            self.lanes.rotate_left(BY % 8);
            self
        }
        pub fn interleave(self, other: Self) -> (Self, Self) {
            let sources = [self.lanes, other.lanes];
            let weave = |base: usize| Self::from_array(from_fn(|i| sources[i % 2][base + i / 2]));
            (weave(0), weave(4))
        }
    }

    #[derive(Clone, Copy)]
    #[repr(C, align(32))]
    pub struct mask32x8 { lanes: [i32; 8] }
    impl mask32x8 {
        pub fn splat(value: bool) -> Self { Self { lanes: [-(value as i32); 8] } }
        pub fn any(self) -> bool { self.lanes.iter().any(|n| *n < 0) }
        pub fn to_bitmask(self) -> u64 {
            let mut bits = 0u64;
            for (i, n) in self.lanes.iter().enumerate() { bits |= ((*n < 0) as u64) << i; }
            bits
        }
    }
    impl ::core::ops::Not for mask32x8 {
        type Output = Self;
        fn not(self) -> Self { Self { lanes: self.lanes.map(|n| !n) } }
    }
    impl ::core::ops::BitAnd for mask32x8 {
        type Output = Self;
        fn bitand(self, rhs: Self) -> Self {
            Self { lanes: from_fn(|i| self.lanes[i] & rhs.lanes[i]) }
        }
    }
    pub trait Select<V> {
        fn select(self, yes: V, no: V) -> V;
    }
    impl<T: Lane<8>> Select<Simd<T, 8>> for mask32x8 {
        fn select(self, yes: Simd<T, 8>, no: Simd<T, 8>) -> Simd<T, 8> {
            Simd::from_array(from_fn(|i| if self.lanes[i] < 0 { yes.lanes[i] } else { no.lanes[i] }))
        }
    }

    impl<T: Lane<8>> SimdPartialEq for Simd<T, 8> {
        type Mask = mask32x8;
        fn simd_eq(self, other: Self) -> Self::Mask {
            mask32x8 { lanes: from_fn(|i| -((self.lanes[i] == other.lanes[i]) as i32)) }
        }
        fn simd_ne(self, other: Self) -> Self::Mask { !self.simd_eq(other) }
    }
    pub trait SimdPartialOrd: SimdPartialEq {
        fn simd_lt(self, other: Self) -> Self::Mask;
    }
    impl<T: Lane<8>> SimdPartialOrd for Simd<T, 8> {
        fn simd_lt(self, other: Self) -> Self::Mask {
            mask32x8 { lanes: from_fn(|i| -((self.lanes[i] < other.lanes[i]) as i32)) }
        }
    }

    pub trait SimdUint { fn reduce_min(self) -> u32; }
    impl SimdUint for u32x8 {
        fn reduce_min(self) -> u32 { self.lanes.into_iter().min().unwrap() }
    }
    impl ::core::ops::BitOr for u32x8 {
        type Output = Self;
        fn bitor(self, rhs: Self) -> Self {
            Self::from_array(from_fn(|i| self.lanes[i] | rhs.lanes[i]))
        }
    }

    pub trait StdFloat: Sized {
        fn sqrt(self) -> Self;
        fn mul_add(self, factor: Self, term: Self) -> Self;
    }
    impl StdFloat for f32x8 {
        fn sqrt(self) -> Self { Self::from_array(self.lanes.map(f32::sqrt)) }
        fn mul_add(self, factor: Self, term: Self) -> Self {
            Self::from_array(from_fn(|i| self.lanes[i].mul_add(factor.lanes[i], term.lanes[i])))
        }
    }
    impl ::core::ops::Neg for f32x8 {
        type Output = Self;
        fn neg(self) -> Self { Self::from_array(self.lanes.map(|value| -value)) }
    }
    impl ::core::ops::Add for f32x8 {
        type Output = Self;
        fn add(self, rhs: Self) -> Self {
            Self::from_array(from_fn(|i| self.lanes[i] + rhs.lanes[i]))
        }
    }
    impl ::core::ops::Sub for f32x8 {
        type Output = Self;
        fn sub(self, rhs: Self) -> Self {
            Self::from_array(from_fn(|i| self.lanes[i] - rhs.lanes[i]))
        }
    }
    impl ::core::ops::Mul for f32x8 {
        type Output = Self;
        fn mul(self, rhs: Self) -> Self {
            Self::from_array(from_fn(|i| self.lanes[i] * rhs.lanes[i]))
        }
    }
    impl ::core::ops::Div for f32x8 {
        type Output = Self;
        fn div(self, rhs: Self) -> Self {
            Self::from_array(from_fn(|i| self.lanes[i] / rhs.lanes[i]))
        }
    }
"#;
