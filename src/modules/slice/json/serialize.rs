/// Supply the original caller's serializer and its concrete error type.
pub trait CrabsdenJsonSerialize {
    type Error: ::std::fmt::Debug;
    fn crabsden_json_serialize(&self) -> Result<Vec<u8>, Self::Error>;
}
