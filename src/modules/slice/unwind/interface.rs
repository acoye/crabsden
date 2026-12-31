/// Run the callback exactly once, synchronously, inside a Rust unwind boundary.
pub trait CrabsdenUnwind: ::core::marker::Copy {
    type Payload;
    fn crabsden_unwind<T, F: FnOnce() -> T>(
        self,
        callback: F,
    ) -> ::core::result::Result<T, Self::Payload>;
}
