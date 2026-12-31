include!("interface.rs");
include!("bridge.rs");

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Write};

    #[derive(Default)]
    struct Sink {
        bytes: Vec<u8>,
        flushed: usize,
    }

    impl Write for Sink {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            // Exercise partial writes to a caller-owned sink.
            self.bytes.write(&data[..data.len().min(3)])
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushed += 1;
            Err(io::Error::other("flush failed"))
        }
    }

    #[test]
    fn finish_consumes_the_writer_and_preserves_partial_writes_and_io_errors() {
        let mut actual = Sink::default();
        let mut encoder = CrabsdenPng018.crabsden_png_encoder(&mut actual, 1, 1);
        encoder.crabsden_png_color(CrabsdenPngColor::Rgb);
        let mut writer = encoder.crabsden_png_header().unwrap();
        writer.crabsden_png_data(&[3, 5, 11]).unwrap();
        let error = writer.crabsden_png_finish().unwrap_err();
        assert!(
            matches!(&error, png::EncodingError::IoError(e) if e.kind() == io::ErrorKind::Other)
        );

        let mut expected = Sink::default();
        let mut encoder = png::Encoder::new(&mut expected, 1, 1);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[3, 5, 11]).unwrap();
        let original = writer.finish().unwrap_err();
        assert_eq!(format!("{error:?}"), format!("{original:?}"));
        assert_eq!(actual.bytes, expected.bytes);
        assert_eq!(actual.flushed, 1);
        assert_eq!(actual.flushed, expected.flushed);
    }
}
