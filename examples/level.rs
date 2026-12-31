//! A self-contained source example. Select the library function with --function.
pub fn level(input: u8) -> u8 {
    if input <= 100 { input } else { 100 }
}
fn main() {
    assert_eq!(level(255), 100);
}
