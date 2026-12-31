    type Stream: From<::std::fs::File>;
    fn stream_from_file(file: ::std::fs::File) -> Self::Stream;
    fn stream_piped() -> Self::Stream;
    fn stream_null() -> Self::Stream;
    fn stream_inherit() -> Self::Stream;
    fn stdin<S: Into<Self::Stream>>(&mut self, stream: S) -> &mut Self;
    fn stdout<S: Into<Self::Stream>>(&mut self, stream: S) -> &mut Self;
    fn stderr<S: Into<Self::Stream>>(&mut self, stream: S) -> &mut Self;
