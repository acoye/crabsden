/// Use only where the source consumes the parse result immediately with ok().
pub fn crabsden_parse_json(bytes: &[u8]) -> Result<CrabsdenJsonValue, ()> {
    let value = ::serde_json::from_slice::<::serde_json::Value>(bytes).map_err(|_| ())?;
    from_serde_json(&value).ok_or(())
}
