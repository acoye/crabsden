#[derive(Clone, Copy)]
pub struct CrabsdenPng018;

impl CrabsdenPng for CrabsdenPng018 {
    type Encoder<W: ::std::io::Write> = ::png::Encoder<'static, W>;

    fn crabsden_png_encoder<W: ::std::io::Write>(
        self,
        sink: W,
        width: u32,
        height: u32,
    ) -> Self::Encoder<W> {
        ::png::Encoder::new(sink, width, height)
    }
}

impl<W: ::std::io::Write> CrabsdenPngEncoder for ::png::Encoder<'static, W> {
    type Error = ::png::EncodingError;
    type Writer = ::png::Writer<W>;

    fn crabsden_png_color(&mut self, color: CrabsdenPngColor) {
        self.set_color(match color {
            CrabsdenPngColor::Grayscale => ::png::ColorType::Grayscale,
            CrabsdenPngColor::Rgb => ::png::ColorType::Rgb,
            CrabsdenPngColor::Indexed => ::png::ColorType::Indexed,
            CrabsdenPngColor::GrayscaleAlpha => ::png::ColorType::GrayscaleAlpha,
            CrabsdenPngColor::Rgba => ::png::ColorType::Rgba,
        });
    }

    fn crabsden_png_depth(&mut self, depth: CrabsdenPngDepth) {
        self.set_depth(match depth {
            CrabsdenPngDepth::One => ::png::BitDepth::One,
            CrabsdenPngDepth::Two => ::png::BitDepth::Two,
            CrabsdenPngDepth::Four => ::png::BitDepth::Four,
            CrabsdenPngDepth::Eight => ::png::BitDepth::Eight,
            CrabsdenPngDepth::Sixteen => ::png::BitDepth::Sixteen,
        });
    }

    fn crabsden_png_header(self) -> ::core::result::Result<Self::Writer, Self::Error> {
        self.write_header()
    }
}

impl<W: ::std::io::Write> CrabsdenPngWriter for ::png::Writer<W> {
    type Error = ::png::EncodingError;

    fn crabsden_png_data(&mut self, bytes: &[u8]) -> ::core::result::Result<(), Self::Error> {
        self.write_image_data(bytes)
    }

    fn crabsden_png_finish(self) -> ::core::result::Result<(), Self::Error> {
        self.finish()
    }
}
