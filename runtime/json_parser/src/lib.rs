//! Check the binding shipped in generated, separately built adapters.
include!("bridge.rs");

#[cfg(feature = "png")]
pub use png::DecodingError;
#[cfg(feature = "zip")]
pub use zip::result::ZipError;

#[test]
fn malformed_input_retains_the_original_error() {
    assert_eq!(__crabsden_from_slice::<u8>(b"12").unwrap(), 12);
    assert!(__crabsden_from_slice::<u8>(b"[").unwrap_err().is_data());
}
