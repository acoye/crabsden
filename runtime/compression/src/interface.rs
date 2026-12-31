/// Supply the same codec, buffering and compression levels as the source.
pub trait CrabsdenCompression: ::core::marker::Copy {
    type Gzip<W: ::std::io::Write>: CrabsdenFinish<W>;
    type Zlib<W: ::std::io::Write>: CrabsdenFinish<W>;
    type Decoder<R: ::std::io::BufRead>: CrabsdenDecoder<R>;
    type Inflate: CrabsdenInflate;
    fn crabsden_gzip<W: ::std::io::Write>(self, out: W, level: CrabsdenLevel) -> Self::Gzip<W>;
    fn crabsden_zlib<W: ::std::io::Write>(self, out: W, level: CrabsdenLevel) -> Self::Zlib<W>;
    fn crabsden_decoder<R: ::std::io::BufRead>(self, input: R) -> Self::Decoder<R>;
    fn crabsden_inflate(self, header: bool) -> Self::Inflate;
}

pub trait CrabsdenFinish<W>: ::std::io::Write {
    fn finish(self) -> ::std::io::Result<W>;
}

pub trait CrabsdenDecoder<R>: ::std::io::Read {
    fn into_inner(self) -> R;
}

pub trait CrabsdenInflate {
    type Error;
    fn total_in(&self) -> u64;
    fn total_out(&self) -> u64;
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        flush: CrabsdenFlush,
    ) -> ::core::result::Result<CrabsdenStatus, Self::Error>;
}

pub enum CrabsdenLevel {
    None,
    Fast,
    Default,
    Best,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CrabsdenFlush {
    None = 0,
    Sync = 2,
    Finish = 4,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CrabsdenStatus {
    Ok,
    BufError,
    StreamEnd,
}
