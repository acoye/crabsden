pub fn reading(raw: u8) -> u16 {
    scale::next(byte_value::widen(raw))
}
