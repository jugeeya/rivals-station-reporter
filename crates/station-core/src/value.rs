//! Reading loosely-typed JSON: the hub, matching and start.gg code all pass
//! `serde_json::Value` records around, with ids that may be numbers or strings.

use serde_json::Value;

/// Is there anything there? Missing, null, `false`, `0` and empty
/// strings/arrays/objects are all "no".
pub(crate) fn truthy<'a>(v: impl Into<Option<&'a Value>>) -> bool {
    match v.into() {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_none_or(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// The value as plain text: strings unquoted, everything else as written.
/// Two ids are the same id when these are equal.
pub(crate) fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// A whole number, from a number or a numeric string.
pub(crate) fn int<'a>(v: impl Into<Option<&'a Value>>) -> Option<i64> {
    match v.into()? {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}
