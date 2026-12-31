// Compact JSON for the finite, key-sorted value model. Keep the same
// initial allocation and append unescaped UTF-8 fragments as whole slices.
fn crabsden_json_quote(out: &mut String, text: &str) {
    out.push('"');
    let mut start = 0;
    for (i, byte) in text.bytes().enumerate() {
        if byte < 32 || byte == b'"' || byte == b'\\' {
            // An ASCII byte always starts and ends on UTF-8 boundaries.
            out.push_str(&text[start..i]);
            match byte {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                8 => out.push_str("\\b"),
                9 => out.push_str("\\t"),
                10 => out.push_str("\\n"),
                12 => out.push_str("\\f"),
                13 => out.push_str("\\r"),
                _ => out.push_str(&format!("\\u{:04x}", byte)),
            }
            start = i + 1;
        }
    }
    out.push_str(&text[start..]);
    out.push('"');
}

fn crabsden_json_float(out: &mut String, value: f64) -> Result<(), &'static str> {
    // Rust's shortest formatter can choose the larger decimal on a tie.
    // Explicit precision rounds ties to even. Keep the shortest spelling
    // if rounding would leave an asymmetric round-trip interval.
    let shortest = format!("{:e}", value);
    let (mantissa, _) = shortest.split_once('e').ok_or("invalid JSON float")?;
    let precision = mantissa.split_once('.').map_or(0, |(_, tail)| tail.len());
    let nearest = format!("{:.*e}", precision, value);
    let decimal = if nearest != shortest && nearest.parse::<f64>().ok() == Some(value) {
        nearest
    } else {
        shortest
    };
    let (mantissa, suffix) = decimal.split_once('e').ok_or("invalid JSON float")?;
    let exponent = suffix.parse::<i32>().map_err(|_| "invalid JSON exponent")?;
    if !(-5..=15).contains(&exponent) {
        out.push_str(mantissa);
        out.push('e');
        if exponent >= 0 {
            out.push('+');
        }
        out.push_str(suffix);
        return Ok(());
    }

    // Retain the sign of negative zero and a decimal point on integers.
    let magnitude = if let Some(rest) = mantissa.strip_prefix('-') {
        out.push('-');
        rest
    } else {
        mantissa
    };
    let digits = magnitude.replace('.', "");
    if exponent < 0 {
        out.push_str("0.");
        for _ in 1..-exponent {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        let point = exponent as usize + 1;
        if point < digits.len() {
            let (whole, fraction) = digits.split_at(point);
            out.push_str(whole);
            out.push('.');
            out.push_str(fraction);
        } else {
            out.push_str(&digits);
            for _ in digits.len()..point {
                out.push('0');
            }
            out.push_str(".0");
        }
    }
    Ok(())
}

fn crabsden_json_encode(out: &mut String, value: &CrabsdenJsonValue) -> Result<(), &'static str> {
    match value {
        CrabsdenJsonValue::Null => out.push_str("null"),
        CrabsdenJsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        CrabsdenJsonValue::Number(n) => match n.0 {
            CrabsdenJsonRepr::Unsigned(v) => out.push_str(&v.to_string()),
            CrabsdenJsonRepr::Negative(v) => out.push_str(&v.to_string()),
            CrabsdenJsonRepr::Float(v) => crabsden_json_float(out, v)?,
        },
        CrabsdenJsonValue::String(s) => crabsden_json_quote(out, s),
        CrabsdenJsonValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                crabsden_json_encode(out, item)?;
            }
            out.push(']');
        }
        CrabsdenJsonValue::Object(fields) => {
            out.push('{');
            for (i, (key, item)) in fields.iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                crabsden_json_quote(out, key);
                out.push(':');
                crabsden_json_encode(out, item)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

pub fn crabsden_json_to_string(value: &CrabsdenJsonValue) -> Result<String, &'static str> {
    let mut out = String::with_capacity(128);
    crabsden_json_encode(&mut out, value)?;
    Ok(out)
}

pub fn crabsden_json_to_vec(value: &CrabsdenJsonValue) -> Result<Vec<u8>, &'static str> {
    Ok(crabsden_json_to_string(value)?.into_bytes())
}
