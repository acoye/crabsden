//! Eight unsigned lanes, aligned to the vector size. The only supported
//! widening cast is u16 -> u32. Keeping its result generic allows both
//! explicit and context-inferred casts without inferring an unrelated type.
const HALF: &str = r#"
    #[derive(Clone, Copy)]
    #[repr(C, align(16))]
    pub struct Halves { lanes: [u16; 8] }
    pub use self::Halves as u16x8;
"#;

const WORD: &str = r#"
    #[derive(Clone, Copy)]
    #[repr(C, align(32))]
    pub struct Wide<T> { lanes: [T; 8] }
    pub type Words = Wide<u32>;
    pub use self::Words as u32x8;
"#;

const CAST: &str = r#"
    pub trait Widen: From<u16> + Copy {}
    impl Widen for u32 {}

    impl Halves {
        pub fn cast<T: Widen>(self) -> Wide<T> {
            Wide { lanes: self.lanes.map(T::from) }
        }
    }
"#;

const VIEWS: &str = r#"
    impl VECTOR {
        pub fn from_array(lanes: [LANE; 8]) -> Self { Self { lanes } }
        pub fn to_array(self) -> [LANE; 8] { self.lanes }
        pub fn splat(value: LANE) -> Self { Self { lanes: [value; 8] } }
        pub fn from_slice(slice: &[LANE]) -> Self {
            let Some(lanes) = slice.first_chunk::<8>() else {
                ::std::process::abort()
            };
            Self { lanes: *lanes }
        }
        pub fn copy_to_slice(self, slice: &mut [LANE]) {
            let Some(lanes) = slice.first_chunk_mut::<8>() else {
                ::std::process::abort()
            };
            *lanes = self.lanes;
        }
    }

"#;

const OPERATIONS: &str = r#"
    impl ::core::ops::Add for VECTOR {
        type Output = Self;
        fn add(self, rhs: Self) -> Self {
            Self::from_array(::core::array::from_fn(|i| self.lanes[i].wrapping_add(rhs.lanes[i])))
        }
    }
    impl ::core::ops::BitAnd for VECTOR {
        type Output = Self;
        fn bitand(self, rhs: Self) -> Self {
            Self::from_array(::core::array::from_fn(|i| self.lanes[i] & rhs.lanes[i]))
        }
    }
    impl ::core::ops::Shl<LANE> for VECTOR {
        type Output = Self;
        fn shl(self, n: LANE) -> Self {
            Self::from_array(self.lanes.map(|x| x.wrapping_shl(u32::from(n))))
        }
    }
    impl ::core::ops::Shr<LANE> for VECTOR {
        type Output = Self;
        fn shr(self, n: LANE) -> Self {
            Self::from_array(self.lanes.map(|x| x.wrapping_shr(u32::from(n))))
        }
    }
"#;

const TO_BYTES: &str = r#"
    pub trait ToBytes: Sized {
        type Bytes;
        fn to_le_bytes(self) -> Self::Bytes;
        fn from_le_bytes(bytes: Self::Bytes) -> Self;
    }
"#;

const CONVERSION: &str = r#"
    impl ToBytes for VECTOR {
        type Bytes = BYTES;
        fn to_le_bytes(self) -> Self::Bytes {
            BYTES::from_array(::core::array::from_fn(|i| self.lanes[i / SIZE].to_le_bytes()[i % SIZE]))
        }
        fn from_le_bytes(bytes: Self::Bytes) -> Self {
            let raw = bytes.to_array();
            Self::from_array(::core::array::from_fn(|i| {
                LANE::from_le_bytes(::core::array::from_fn(|j| raw[SIZE * i + j]))
            }))
        }
    }
"#;

pub(super) fn operators(out: &mut String, vector: &str, lane: &str) {
    out.push_str(&OPERATIONS.replace("VECTOR", vector).replace("LANE", lane));
}

pub(super) fn install(out: &mut String, half: bool, word: bool, convert: bool) {
    if convert {
        out.push_str(TO_BYTES);
    }
    for (used, definition, vector, lane, bytes, size) in [
        (half, HALF, "Halves", "u16", "Bytes16", "2"),
        (word, WORD, "Words", "u32", "Bytes32", "4"),
    ] {
        if used {
            out.push_str(definition);
            out.push_str(&VIEWS.replace("VECTOR", vector).replace("LANE", lane));
            operators(out, vector, lane);
            if convert {
                out.push_str(
                    &CONVERSION
                        .replace("VECTOR", vector)
                        .replace("LANE", lane)
                        .replace("BYTES", bytes)
                        .replace("SIZE", size),
                );
            }
        }
    }
    if half && word {
        out.push_str(CAST);
    }
}
