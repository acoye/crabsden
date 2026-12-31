pub(crate) const FULL_SCALE: u16 = 255;

pub(crate) fn rounded(numerator: u16, denominator: u16) -> u16 {
    (numerator + denominator / 2) / denominator
}
