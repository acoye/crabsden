
#[allow(dead_code)]
mod __rr_panic {
    pub(super) fn abort(message: &str) -> ! {
        abort_at(message, &[])
    }

    pub(super) fn abort_at(message: &str, location: &[u8]) -> ! {
        // A slice writer truncates at a byte boundary, even inside UTF-8.
        let pieces: [&[u8]; 6] = [
            b"panicked",
            if location.is_empty() { b": " } else { b" at " },
            location,
            if location.is_empty() { b"" } else { b":\n" },
            message.as_bytes(),
            b"\n",
        ];
        let mut bytes = [0u8; 1024];
        let mut rest = &mut bytes[..];
        for piece in pieces {
            let _ = ::std::io::Write::write(&mut rest, piece);
        }
        let length = 1024 - rest.len();
        let _ = ::std::io::Write::write(&mut ::std::io::stderr(), &bytes[..length]);
        ::std::process::abort()
    }
}
