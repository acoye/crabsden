// Import CrabsdenJsonSerialize from the projected crate into this scope.
// Pass &CrabsdenJsonArgument(data) with the original borrowed data.
pub struct CrabsdenJsonArgument<'a, T>(pub &'a T);

impl<T: ::serde::Serialize> CrabsdenJsonSerialize for CrabsdenJsonArgument<'_, T> {
    type Error = ::serde_json::Error;

    fn crabsden_json_serialize(&self) -> Result<Vec<u8>, Self::Error> {
        ::serde_json::to_vec(self.0)
    }
}
