mod limits;

pub fn clipped(value: u8) -> u8 {
    if value > limits::upper() {
        limits::upper()
    } else {
        value
    }
}
