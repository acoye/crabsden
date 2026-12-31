// Match the reviewed JSON diagnostics, including pretty collections and
// compact numeric spellings. A derived Debug would expose the internal
// representation of numbers and use different labels for collections.
impl ::std::fmt::Debug for CrabsdenJsonNumber {
    fn fmt(&self, out: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        let digits = crabsden_json_to_string(&CrabsdenJsonValue::Number(*self))
            .map_err(|_| ::std::fmt::Error)?;
        out.write_str(&format!("Number({})", digits))
    }
}

impl ::std::fmt::Debug for CrabsdenJsonValue {
    fn fmt(&self, out: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        match self {
            Self::Null => out.write_str("Null"),
            Self::Bool(b) => out.write_str(&format!("Bool({})", b)),
            Self::Number(n) => ::std::fmt::Debug::fmt(n, out),
            Self::String(s) => out.write_str(&format!("String({:?})", s)),
            Self::Array(items) => {
                out.write_str("Array ")?;
                ::std::fmt::Debug::fmt(items, out)
            }
            Self::Object(fields) => {
                out.write_str("Object ")?;
                ::std::fmt::Debug::fmt(fields, out)
            }
        }
    }
}
