pub fn parse_owned<T: ::serde::de::DeserializeOwned>(
    bytes: &[u8],
) -> ::core::result::Result<T, ::serde_json::Error> {
    ::serde_json::from_slice(bytes)
}
