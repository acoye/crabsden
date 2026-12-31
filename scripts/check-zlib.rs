//! Standalone smoke test for a reviewed, generated zlib library.
//! Run in an isolated Cargo project as described in docs/validation.md.
#![forbid(unsafe_code)]

fn adler(data: &[u8]) -> [u8; 4] {
    let (mut a, mut b) = (1_u32, 0_u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    ((b << 16) | a).to_be_bytes()
}

// A separate encoder for RFC 1950 streams made of uncompressed blocks.
// Using stored blocks gives the decoder an input independent of zip::compress.
fn stored(data: &[u8]) -> Vec<u8> {
    let mut stream = vec![0x78, 0x01];
    let mut rest = data;
    loop {
        let n = rest.len().min(usize::from(u16::MAX));
        let (chunk, tail) = rest.split_at(n);
        let len = u16::try_from(n).unwrap();
        stream.push(u8::from(tail.is_empty()));
        stream.extend(len.to_le_bytes());
        stream.extend((!len).to_le_bytes());
        stream.extend(chunk);
        if tail.is_empty() {
            break;
        }
        rest = tail;
    }
    stream.extend(adler(data));
    stream
}

fn check(data: &[u8], encoded: &[u8]) {
    assert_eq!(&encoded[encoded.len() - 4..], adler(data));
    let mut dest = vec![0x5a; data.len()];
    assert_eq!(zip::decompress(encoded, &mut dest).unwrap(), data.len());
    assert_eq!(dest, data);
    if !data.is_empty() {
        let short = &mut dest[..data.len() - 1];
        assert!(matches!(
            zip::decompress(encoded, short),
            Err(zip::Error::TooSmall)
        ));
    }
    let mut bad = encoded.to_vec();
    *bad.last_mut().unwrap() ^= 1;
    assert!(matches!(
        zip::decompress(&bad, &mut dest),
        Err(zip::Error::Invalid)
    ));
    assert!(matches!(
        zip::decompress(&encoded[..encoded.len() - 1], &mut dest),
        Err(zip::Error::Invalid)
    ));
}

fn main() {
    let sizes = [0, 1, 15, 16, 17, 32767, 32768, 32769, 65534, 65535, 65536];
    let mut cases = 0;
    for size in sizes {
        let data = (0..size)
            .map(|i| (i * 37 + i / 117) as u8)
            .collect::<Vec<_>>();
        check(&data, &stored(&data));
        let mut encoded = vec![0; zip::compress_bound(size)];
        for level in 0..=10 {
            let len = zip::compress(&data, level, &mut encoded);
            check(&data, &encoded[..len]);
            cases += 1;
        }
    }
    println!(
        "Passed {} independent streams and {cases} round trips",
        sizes.len()
    );
}
