mod __rr_tracked {
    use ::std::sync::atomic::{AtomicUsize, Ordering};
    static REQUESTS: AtomicUsize = AtomicUsize::new(0);
    pub(super) struct Box<T>(::std::boxed::Box<T>);
    impl<T> Box<T> {
        pub(super) fn new(value: T) -> Self {
            super::__rr_note_request(::std::mem::size_of::<T>());
            REQUESTS.fetch_add(1, Ordering::Relaxed);
            Self(::std::boxed::Box::new(value))
        }
    }
    impl<T> ::std::ops::Drop for Box<T> {
        fn drop(&mut self) {
            super::__rr_note_request(::std::mem::size_of_val(&*self.0));
        }
    }
}
