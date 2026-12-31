use crate::scale::{FULL_SCALE, rounded as divide};

pub fn percent(value: u8) -> u16 {
    divide(u16::from(value) * 100, FULL_SCALE)
}
