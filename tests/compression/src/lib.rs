use flate2::{
    Compression as Level, Decompress, FlushDecompress as Flush, Status,
    bufread::GzDecoder as Reader,
    write::{GzEncoder as Writer, ZlibEncoder},
};
use std::io::{Read, Write};

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut enc = Writer::new(Vec::new(), Level::fast());
    enc.write_all(bytes).unwrap();
    enc.finish().unwrap()
}

fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Level::best());
    enc.write_all(bytes).unwrap();
    enc.finish().unwrap()
}

pub fn pack(bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
    (gzip(bytes), zlib(bytes))
}

// Both mutations are caller-visible. Coercing input to &[u8] would
// advance a copy of the slice instead of the caller's cursor.
pub fn observable(input: &mut &[u8], output: &mut Vec<u8>) -> (u8, u8, u8) {
    let _ = Reader::new(input);
    let mut enc = ZlibEncoder::new(output, Level::default());
    enc.write_all(b"content").unwrap();
    enc.finish().unwrap();
    (Flush::None as u8, Flush::Sync as u8, Flush::Finish as u8)
}

pub fn gunzip(bytes: &[u8]) -> std::io::Result<(Vec<u8>, usize)> {
    let mut stream = Reader::new(bytes);
    let mut data = Vec::new();
    stream.read_to_end(&mut data)?;
    Ok((data, stream.into_inner().len()))
}

pub fn unpack(bytes: &[u8], out: &mut [u8]) -> Result<(bool, u64, u64), ()> {
    let mut stream = Decompress::new(true);
    let status = stream
        .decompress(bytes, out, Flush::Finish)
        .map_err(|_| ())?;
    Ok((
        status == Status::StreamEnd,
        stream.total_in(),
        stream.total_out(),
    ))
}
