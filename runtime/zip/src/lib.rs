include!("interface.rs");
include!("bridge.rs");

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};

    struct Tracked<'a>(Cursor<Vec<u8>>, &'a Cell<usize>);

    impl Read for Tracked<'_> {
        fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
            self.0.read(data)
        }
    }

    impl Seek for Tracked<'_> {
        fn seek(&mut self, whence: SeekFrom) -> io::Result<u64> {
            self.0.seek(whence)
        }
    }

    impl Drop for Tracked<'_> {
        fn drop(&mut self) {
            self.1.set(self.1.get() + 1);
        }
    }

    #[test]
    fn raw_and_decoded_entry_borrows_preserve_reader_ownership() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("data", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&[7; 4096]).unwrap();
        let drops = Cell::new(0);
        let mut file = Tracked(writer.finish().unwrap(), &drops);
        let mut archive = CrabsdenZip905.crabsden_zip_open(&mut file).unwrap();
        let mut raw = archive.crabsden_zip_raw(0).unwrap();
        let mut bytes = vec![];
        raw.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes.len() as u64, raw.crabsden_zip_compressed_size());
        assert!(bytes.len() < 4096);
        drop(raw);
        let mut decoded = archive.crabsden_zip_index(0).unwrap();
        let mut prefix = [0; 31];
        decoded.read_exact(&mut prefix).unwrap();
        assert_eq!(prefix, [7; 31]);
        drop(decoded);
        drop(archive);
        assert_eq!(drops.get(), 0);
        file.rewind().unwrap();
        let owned = CrabsdenZip905.crabsden_zip_open(file).unwrap();
        assert_eq!(drops.get(), 0);
        drop(owned);
        assert_eq!(drops.get(), 1);
        assert!(
            CrabsdenZip905
                .crabsden_zip_open(Tracked(Cursor::new(vec![]), &drops))
                .is_err()
        );
        assert_eq!(drops.get(), 2);
    }
}
