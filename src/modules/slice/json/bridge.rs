// Include this in a caller with the reviewed serde_json dependency and
// CrabsdenJsonValue and CrabsdenJsonNumber from the projected library.
// A guarded conversion keeps arbitrary-precision numbers from being
// silently rounded. Bound untrusted input depth before building the tree.
pub fn from_serde_json(input: &::serde_json::Value) -> Option<CrabsdenJsonValue> {
    use ::serde_json::Value;
    use CrabsdenJsonValue as Tree;
    Some(match input {
        Value::Null => Tree::Null,
        Value::Bool(v) => Tree::Bool(*v),
        Value::Number(n) => {
            let number = if let Some(v) = n.as_u64() {
                CrabsdenJsonNumber::from(v)
            } else if let Some(v) = n.as_i64() {
                CrabsdenJsonNumber::from(v)
            } else {
                let v = n.as_f64()?;
                if ::serde_json::Number::from_f64(v).as_ref() != Some(n) {
                    return None;
                }
                CrabsdenJsonNumber::from_f64(v)?
            };
            Tree::Number(number)
        }
        Value::String(v) => Tree::String(v.clone()),
        Value::Array(values) => {
            Tree::Array(values.iter().map(from_serde_json).collect::<Option<_>>()?)
        }
        Value::Object(map) => Tree::Object(
            map.iter()
                .map(|(key, value)| Some((key.clone(), from_serde_json(value)?)))
                .collect::<Option<_>>()?,
        ),
    })
}

pub fn to_serde_json(input: &CrabsdenJsonValue) -> ::serde_json::Value {
    use ::serde_json::Value;
    use CrabsdenJsonValue as Tree;
    match input {
        Tree::Null => Value::Null,
        Tree::Bool(v) => Value::Bool(*v),
        Tree::Number(n) => {
            if let Some(v) = n.as_u64() {
                Value::from(v)
            } else if let Some(v) = n.as_i64() {
                Value::from(v)
            } else {
                Value::from(n.as_f64().expect("finite JSON number"))
            }
        }
        Tree::String(v) => Value::String(v.clone()),
        Tree::Array(values) => Value::Array(values.iter().map(to_serde_json).collect()),
        Tree::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), to_serde_json(value)))
                .collect(),
        ),
    }
}
