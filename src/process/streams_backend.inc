    type Stream = ::std::process::Stdio;
    fn stream_from_file(file: ::std::fs::File) -> Self::Stream {
        ::std::process::Stdio::from(file)
    }
    fn stream_piped() -> Self::Stream {
        ::std::process::Stdio::piped()
    }
    fn stream_null() -> Self::Stream {
        ::std::process::Stdio::null()
    }
    fn stream_inherit() -> Self::Stream {
        ::std::process::Stdio::inherit()
    }
    fn stdin<S: Into<Self::Stream>>(&mut self, stream: S) -> &mut Self {
        ::std::process::Command::stdin(self, stream)
    }
    fn stdout<S: Into<Self::Stream>>(&mut self, stream: S) -> &mut Self {
        ::std::process::Command::stdout(self, stream)
    }
    fn stderr<S: Into<Self::Stream>>(&mut self, stream: S) -> &mut Self {
        ::std::process::Command::stderr(self, stream)
    }
