//! Helpers for reading and writing loosely-typed JSON (character cards, chat
//! files, the settings blob).
//!
//! Reads never panic: a missing key or a value of the wrong type falls back to
//! the caller's default. Writes create the object they need, so a missing
//! parent is not a crash. Where a slice of the settings blob is read and
//! written in more than one place, a typed view in [`crate::settings`] sits on
//! top of these instead of string keys scattered through the callers.

use serde_json::{json, Map, Value};

pub fn jstr(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

pub fn ji64(v: &Value, key: &str, default: i64) -> i64 {
    match v.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|x| x as i64))
            .unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
        _ => default,
    }
}

pub fn jbool(v: &Value, key: &str, default: bool) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 0).unwrap_or(default),
        _ => default,
    }
}

/// Like [`jbool`], but also accepts the strings a hand-edited SillyTavern
/// settings file carries: `"true"`, `"on"`, `"yes"` (any case), and their
/// negatives. Anything else falls back to `default`.
pub fn jlenient_bool(v: &Value, key: &str, default: bool) -> bool {
    match v.get(key) {
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "on" | "yes" | "1" => true,
            "false" | "off" | "no" | "0" => false,
            _ => default,
        },
        _ => jbool(v, key, default),
    }
}

/// A number as `f64` (integers included), or `default`.
pub fn jf64(v: &Value, key: &str, default: f64) -> f64 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
        _ => default,
    }
}

/// The array at `key` (cloned), or an empty one.
pub fn jarr(v: &Value, key: &str) -> Vec<Value> {
    v.get(key)
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default()
}

// ------------------------------------------------------------------- writes

/// `v` as an object, replacing a non-object (and a null) with `{}`; returns it
/// mutably. Every setter below goes through this, so writing into a missing
/// or wrong-typed parent creates the object instead of panicking.
pub fn ensure_object(v: &mut Value) -> &mut Map<String, Value> {
    if !v.is_object() {
        *v = Value::Object(Map::new());
    }
    v.as_object_mut().expect("just made an object")
}

pub fn set_str(v: &mut Value, key: &str, x: &str) {
    ensure_object(v).insert(key.to_string(), json!(x));
}

pub fn set_i64(v: &mut Value, key: &str, x: i64) {
    ensure_object(v).insert(key.to_string(), json!(x));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fall_back_on_wrong_types() {
        let v = json!({"s": "x", "n": 3, "f": 1.5, "b": true, "a": [1, 2], "bad": []});
        assert_eq!(jstr(&v, "s"), "x");
        assert_eq!(jstr(&v, "missing"), "");
        assert_eq!(jstr(&v, "n"), "");
        assert_eq!(ji64(&v, "n", 0), 3);
        assert_eq!(ji64(&v, "missing", 7), 7);
        assert_eq!(jf64(&v, "f", 0.0), 1.5);
        assert_eq!(jf64(&v, "n", 0.0), 3.0);
        assert!(jbool(&v, "b", false));
        assert_eq!(jarr(&v, "a").len(), 2);
        assert!(jarr(&v, "missing").is_empty());
    }

    #[test]
    fn lenient_bools_accept_hand_written_strings() {
        let v = json!({"a": " true ", "b": "ON", "c": "no", "d": true, "e": 0, "f": "?"});
        assert!(jlenient_bool(&v, "a", false));
        assert!(jlenient_bool(&v, "b", false));
        assert!(!jlenient_bool(&v, "c", true));
        assert!(jlenient_bool(&v, "d", false));
        assert!(!jlenient_bool(&v, "e", true));
        assert!(jlenient_bool(&v, "f", true), "an unknown string keeps the default");
        assert!(!jlenient_bool(&v, "missing", false));
    }

    #[test]
    fn writes_create_the_object_and_never_panic() {
        let mut v = Value::Null;
        set_str(&mut v, "a", "x");
        set_i64(&mut v, "b", 2);
        assert_eq!(v["a"], json!("x"));
        assert_eq!(v["b"], json!(2));
        // Writing into a non-object parent replaces it, it does not panic.
        let mut arr = json!([1, 2, 3]);
        set_str(&mut arr, "k", "v");
        assert_eq!(arr["k"], json!("v"));
    }

    #[test]
    fn ensure_object_reuses_an_existing_object() {
        let mut v = json!({"keep": 1});
        ensure_object(&mut v).insert("add".into(), json!(2));
        assert_eq!(v["keep"], json!(1));
        assert_eq!(v["add"], json!(2));
    }
}
