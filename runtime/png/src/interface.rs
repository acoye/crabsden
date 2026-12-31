/// Encode one complete image into the original owned or borrowed sink.
pub trait CrabsdenPng: ::core::marker::Copy {
    type Encoder<W: ::std::io::Write>: CrabsdenPngEncoder;
    fn crabsden_png_encoder<W: ::std::io::Write>(
        self,
        sink: W,
        width: u32,
        height: u32,
    ) -> Self::Encoder<W>;
}

pub trait CrabsdenPngEncoder {
    type Error: ::std::fmt::Debug;
    type Writer: CrabsdenPngWriter;
    fn crabsden_png_color(&mut self, color: CrabsdenPngColor);
    fn crabsden_png_depth(&mut self, depth: CrabsdenPngDepth);
    fn crabsden_png_header(self) -> ::core::result::Result<Self::Writer, Self::Error>;
}

pub trait CrabsdenPngWriter {
    type Error: ::std::fmt::Debug;
    fn crabsden_png_data(&mut self, bytes: &[u8]) -> ::core::result::Result<(), Self::Error>;
    fn crabsden_png_finish(self) -> ::core::result::Result<(), Self::Error>;
}

pub enum CrabsdenPngColor {
    Grayscale,
    Rgb,
    Indexed,
    GrayscaleAlpha,
    Rgba,
}

pub enum CrabsdenPngDepth {
    One,
    Two,
    Four,
    Eight,
    Sixteen,
}
