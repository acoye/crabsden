// A named function pins the higher-ranked callback type while allowing
// serde_json to choose the input lifetime on each call.
pub fn __crabsden_from_slice<T: ::serde::de::DeserializeOwned>(
    bytes: &[u8],
) -> ::core::result::Result<T, ::serde_json::Error> {
    ::serde_json::from_slice::<T>(bytes)
}
