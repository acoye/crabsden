pub fn next(value: u16) -> u16 {
    if value >= 255 {
        byte_value::widen(255)
    } else {
        value + 1
    }
}
