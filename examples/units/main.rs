mod readout;
mod scale;

fn main() {
    assert_eq!(readout::percent(128), 50);
}

#[cfg(test)]
mod tests {
    #[test]
    fn converts_the_full_byte_range() {
        for x in 0..=u8::MAX {
            let percent = (f64::from(x) * 100.0 / 255.0).round() as u16;
            assert_eq!(super::readout::percent(x), percent);
        }
    }
}
