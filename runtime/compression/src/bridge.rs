// The projected library supplies the stream traits. Review the dependency
// version, backend and features against the original build before use.
#[derive(Clone, Copy)]
pub struct CrabsdenFlate2;

impl CrabsdenFlate2 {
    fn level(level: CrabsdenLevel) -> ::flate2::Compression {
        match level {
            CrabsdenLevel::None => ::flate2::Compression::none(),
            CrabsdenLevel::Fast => ::flate2::Compression::fast(),
            CrabsdenLevel::Default => ::flate2::Compression::default(),
            CrabsdenLevel::Best => ::flate2::Compression::best(),
        }
    }
}

impl CrabsdenCompression for CrabsdenFlate2 {
    type Gzip<W: ::std::io::Write> = ::flate2::write::GzEncoder<W>;
    type Zlib<W: ::std::io::Write> = ::flate2::write::ZlibEncoder<W>;
    type Decoder<R: ::std::io::BufRead> = ::flate2::bufread::GzDecoder<R>;
    type Inflate = ::flate2::Decompress;
    fn crabsden_gzip<W: ::std::io::Write>(self, out: W, level: CrabsdenLevel) -> Self::Gzip<W> {
        ::flate2::write::GzEncoder::new(out, Self::level(level))
    }
    fn crabsden_zlib<W: ::std::io::Write>(self, out: W, level: CrabsdenLevel) -> Self::Zlib<W> {
        ::flate2::write::ZlibEncoder::new(out, Self::level(level))
    }
    fn crabsden_decoder<R: ::std::io::BufRead>(self, input: R) -> Self::Decoder<R> {
        ::flate2::bufread::GzDecoder::new(input)
    }
    fn crabsden_inflate(self, header: bool) -> Self::Inflate {
        ::flate2::Decompress::new(header)
    }
}

impl<W: ::std::io::Write> CrabsdenFinish<W> for ::flate2::write::GzEncoder<W> {
    fn finish(self) -> ::std::io::Result<W> {
        ::flate2::write::GzEncoder::finish(self)
    }
}

impl<W: ::std::io::Write> CrabsdenFinish<W> for ::flate2::write::ZlibEncoder<W> {
    fn finish(self) -> ::std::io::Result<W> {
        ::flate2::write::ZlibEncoder::finish(self)
    }
}

impl<R: ::std::io::BufRead> CrabsdenDecoder<R> for ::flate2::bufread::GzDecoder<R> {
    fn into_inner(self) -> R {
        ::flate2::bufread::GzDecoder::into_inner(self)
    }
}

impl CrabsdenInflate for ::flate2::Decompress {
    type Error = ::flate2::DecompressError;
    fn total_in(&self) -> u64 {
        ::flate2::Decompress::total_in(self)
    }
    fn total_out(&self) -> u64 {
        ::flate2::Decompress::total_out(self)
    }
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        flush: CrabsdenFlush,
    ) -> ::core::result::Result<CrabsdenStatus, Self::Error> {
        let mode = match flush {
            CrabsdenFlush::None => ::flate2::FlushDecompress::None,
            CrabsdenFlush::Sync => ::flate2::FlushDecompress::Sync,
            CrabsdenFlush::Finish => ::flate2::FlushDecompress::Finish,
        };
        ::flate2::Decompress::decompress(self, input, output, mode).map(|status| match status {
            ::flate2::Status::Ok => CrabsdenStatus::Ok,
            ::flate2::Status::BufError => CrabsdenStatus::BufError,
            ::flate2::Status::StreamEnd => CrabsdenStatus::StreamEnd,
        })
    }
}
