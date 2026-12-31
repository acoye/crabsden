#[derive(Clone, Copy)]
pub struct CrabsdenRustUnwind;

impl CrabsdenUnwind for CrabsdenRustUnwind {
    type Payload = ::std::boxed::Box<dyn ::std::any::Any + ::core::marker::Send>;
    fn crabsden_unwind<T, F: FnOnce() -> T>(
        self,
        callback: F,
    ) -> ::core::result::Result<T, Self::Payload> {
        ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(callback))
    }
}
