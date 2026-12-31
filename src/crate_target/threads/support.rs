// Runtime source inserted once at the crate root.
#[allow(dead_code, unused_imports)]
pub mod __rr_threads {
    use ::std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use ::std::process::abort;
    use ::std::sync::Arc;
    use ::std::sync::atomic::{AtomicBool, Ordering};
    use ::std::thread;
    // WORKER_HOOK

    pub fn join<A, B, First, Second>(first: First, second: Second) -> (A, B)
    where
        First: FnOnce() -> A + Send,
        Second: FnOnce() -> B,
        A: Send,
    {
        join_with_stack(0, first, second)
    }

    pub fn join_with_stack<A, B, First, Second>(stack: usize, first: First, second: Second) -> (A, B)
    where
        First: FnOnce() -> A + Send,
        Second: FnOnce() -> B,
        A: Send,
    {
        thread::scope(move |scope| {
            let mut builder = thread::Builder::new();
            if stack != 0 {
                builder = builder.stack_size(stack);
            }
            // BEFORE_SPAWN
            let child = builder
                .spawn_scoped(scope, move || worker(first))
                .unwrap_or_else(|_| abort());
            let here = second();
            let there = child.join().unwrap_or_else(|payload| resume_unwind(payload));
            (there, here)
        })
    }

    pub struct Scope<'scope, 'env>(&'scope thread::Scope<'scope, 'env>);

    pub fn scope<'env, F, T>(work: F) -> T
    where
        F: for<'scope> FnOnce(&Scope<'scope, 'env>) -> T,
    {
        thread::scope(|s| work(&Scope(s)))
    }

    // A scoped join waits for the closure, not for its TLS destructors.
    // Rust's scope still waits for the actual worker at the scope boundary.
    struct Output<T> {
        result: ::std::sync::Mutex<Option<thread::Result<T>>>,
        ready: ::std::sync::Condvar,
    }

    impl<T> Drop for Output<T> {
        fn drop(&mut self) {
            if let Some(Err(_)) = self.result.get_mut().unwrap() {
                abort();
            }
        }
    }

    pub struct ScopedJoinHandle<'scope, T> {
        output: Arc<Output<T>>,
        marker: ::std::marker::PhantomData<&'scope ()>,
    }

    impl<T> ScopedJoinHandle<'_, T> {
        pub fn is_finished(&self) -> bool {
            // Only the handle and its worker have claims. The worker must
            // have relinquished its claim before this handle can promise to
            // drop an unjoined result on the caller.
            Arc::strong_count(&self.output) == 1
        }

        pub fn join(self) -> T {
            let mut slot = self.output.result.lock().unwrap();
            while slot.is_none() {
                slot = self.output.ready.wait(slot).unwrap();
            }
            let result = slot.take().unwrap();
            drop(slot);
            result.unwrap_or_else(|payload| resume_unwind(payload))
        }
    }

    impl<'scope, 'env> Scope<'scope, 'env> {
        pub fn spawn<F, T>(&self, work: F) -> ScopedJoinHandle<'scope, T>
        where
            F: FnOnce() -> T + Send + 'scope,
            T: Send + 'scope,
        {
            self.spawn_with_stack(0, work)
        }

        pub fn spawn_with_stack<F, T>(&self, stack: usize, work: F) -> ScopedJoinHandle<'scope, T>
        where
            F: FnOnce() -> T + Send + 'scope,
            T: Send + 'scope,
        {
            let output = Arc::new(Output {
                result: ::std::sync::Mutex::new(None),
                ready: ::std::sync::Condvar::new(),
            });
            let child = output.clone();
            let mut builder = thread::Builder::new();
            if stack != 0 {
                builder = builder.stack_size(stack);
            }
            // BEFORE_SPAWN
            builder
                .spawn_scoped(self.0, move || {
                    worker(move || {
                        let result = catch_unwind(AssertUnwindSafe(work));
                        *child.result.lock().unwrap() = Some(result);
                        child.ready.notify_all();
                        // Whichever owner releases the last reference drops
                        // an unclaimed result, before TLS cleanup on this side.
                        drop(child);
                    });
                })
                .unwrap_or_else(|_| abort());
            ScopedJoinHandle {
                output,
                marker: ::std::marker::PhantomData,
            }
        }
    }

    fn launch<T: Send + 'static>(
        stack: usize,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> thread::JoinHandle<T> {
        let mut builder = thread::Builder::new();
        if stack != 0 {
            builder = builder.stack_size(stack);
        }
        // BEFORE_SPAWN
        builder.spawn(work).unwrap_or_else(|_| abort())
    }

    pub fn spawn_detached_with_stack<F: FnOnce() + Send + 'static>(stack: usize, work: F) {
        drop(launch(stack, move || {
            if catch_unwind(AssertUnwindSafe(|| worker(work))).is_err() {
                abort();
            }
        }));
    }

    pub fn spawn_detached<F: FnOnce() + Send + 'static>(work: F) {
        spawn_detached_with_stack(0, work);
    }

    pub use self::spawn_detached as spawn_endless;

    pub struct JoinHandle<T> {
        child: Option<thread::JoinHandle<Option<T>>>,
        released: Arc<AtomicBool>,
    }

    impl<T> JoinHandle<T> {
        pub fn join(mut self) -> T {
            self.child
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|payload| resume_unwind(payload))
                .expect("joined worker lost its result")
        }
    }

    impl<T> Drop for JoinHandle<T> {
        fn drop(&mut self) {
            // If the worker returned first, await its TLS cleanup and drop
            // the result here. Otherwise dropping the native handle detaches.
            if let Some(child) = self.child.take()
                && self.released.swap(true, Ordering::AcqRel)
                && child.join().is_err()
            {
                abort();
            }
        }
    }

    pub fn spawn_with_stack<T: Send + 'static, F: FnOnce() -> T + Send + 'static>(
        stack: usize,
        work: F,
    ) -> JoinHandle<T> {
        let released = Arc::new(AtomicBool::new(false));
        let other = released.clone();
        let child = launch(stack, move || {
            worker(move || {
                let result = catch_unwind(AssertUnwindSafe(work));
                if other.swap(true, Ordering::AcqRel) {
                    // Already detached. Destroy the result while TLS is live.
                    let value = result.unwrap_or_else(|_| abort());
                    catch_unwind(AssertUnwindSafe(|| drop(value))).unwrap_or_else(|_| abort());
                    None
                } else {
                    Some(result.unwrap_or_else(|payload| resume_unwind(payload)))
                }
            })
        });
        JoinHandle {
            child: Some(child),
            released,
        }
    }

    pub fn spawn<T: Send + 'static, F: FnOnce() -> T + Send + 'static>(work: F) -> JoinHandle<T> {
        spawn_with_stack(0, work)
    }
}
