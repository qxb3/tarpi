//! Host-managed plugin settings: schema validation, defaults, namespace
//! storage at `plugins/data/<plugin-id>/settings.json`, and secret masking.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tarpi_plugin_protocol::{PluginError, SettingField, SettingKind, SettingsSchema};

pub struct PluginSettingsStore {
    plugins_dir: PathBuf,
    cache: Mutex<HashMap<String, Map<String, Value>>>,
}

impl PluginSettingsStore {
    pub fn new(plugins_dir: PathBuf) -> Self {
        Self {
            plugins_dir,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    pub fn settings_path(&self, plugin_id: &str) -> PathBuf {
        crate::plugins::plugins_data_dir(&self.plugins_dir, plugin_id)
            .join("settings.json")
    }

    fn load_raw(&self, plugin_id: &str) -> Map<String, Value> {
        if let Some(v) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
        {
            return v.clone();
        }
        let path = self.settings_path(plugin_id);
        let v = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(plugin_id.to_string(), v.clone());
        v
    }

    fn save_raw(&self, plugin_id: &str, map: &Map<String, Value>) -> Result<(), PluginError> {
        let path = self.settings_path(plugin_id);
        let bytes = serde_json::to_vec_pretty(&Value::Object(map.clone())).map_err(|e| {
            PluginError::new("plugin_error", format!("serialize settings: {e}"))
        })?;
        tarpi_plugin_host::atomic_write(&path, &bytes).map_err(|e| {
            PluginError::new(
                "plugin_error",
                format!("write {}: {e}", path.display()),
            )
        })?;
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(plugin_id.to_string(), map.clone());
        Ok(())
    }

    /// Values for a plugin including schema defaults; secrets remain raw for
    /// the proxy/plugin itself. UI callers use [`masked_values`].
    pub fn values(&self, plugin_id: &str, schema: Option<&SettingsSchema>) -> Map<String, Value> {
        let stored = self.load_raw(plugin_id);
        let mut out = Map::new();
        if let Some(schema) = schema {
            for f in &schema.fields {
                insert_defaults(&mut out, f);
            }
        }
        for (k, v) in stored {
            out.insert(k, v);
        }
        out
    }

    pub fn masked_values(&self, plugin_id: &str, schema: Option<&SettingsSchema>) -> Value {
        let mut values = self.values(plugin_id, schema);
        if let Some(schema) = schema {
            mask_fields(&mut values, &schema.fields);
        }
        Value::Object(values)
    }

    pub fn get(
        &self,
        plugin_id: &str,
        schema: Option<&SettingsSchema>,
        key: &str,
    ) -> Result<Value, PluginError> {
        if let Some(schema) = schema {
            if find_field(&schema.fields, key).is_none() {
                return Err(PluginError::new(
                    "invalid_request",
                    format!("unknown setting `{key}` for `{plugin_id}`"),
                ));
            }
        }
        let values = self.values(plugin_id, schema);
        Ok(lookup_dotted(&values, key).cloned().unwrap_or(Value::Null))
    }

    pub fn set(
        &self,
        plugin_id: &str,
        schema: Option<&SettingsSchema>,
        key: &str,
        value: Value,
    ) -> Result<Value, PluginError> {
        if let Some(schema) = schema {
            let field = find_field(&schema.fields, key).ok_or_else(|| {
                PluginError::new(
                    "invalid_request",
                    format!("unknown setting `{key}` for `{plugin_id}`"),
                )
            })?;
            validate_value(field, &value)?;
        }
        let mut raw = self.load_raw(plugin_id);
        set_dotted(&mut raw, key, value.clone());
        self.save_raw(plugin_id, &raw)?;
        Ok(value)
    }

    /// Write a group value (used by `/plugins` form):
    pub fn set_all(
        &self,
        plugin_id: &str,
        schema: Option<&SettingsSchema>,
        values: &Map<String, Value>,
    ) -> Result<(), PluginError> {
        if let Some(schema) = schema {
            for (k, v) in values {
                let field = find_field(&schema.fields, k).ok_or_else(|| {
                    PluginError::new(
                        "invalid_request",
                        format!("unknown setting `{k}` for `{plugin_id}`"),
                    )
                })?;
                validate_value(field, v)?;
            }
        }
        self.save_raw(plugin_id, values)?;
        Ok(())
    }

    pub fn remove_key(&self, plugin_id: &str, key: &str) -> Result<(), PluginError> {
        let mut raw = self.load_raw(plugin_id);
        raw.remove(key);
        self.save_raw(plugin_id, &raw)
    }

    pub fn settings_for_sync(&self, plugin_id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.settings_path(plugin_id)).ok()
    }

    pub fn replace_settings_for_sync(&self, plugin_id: &str, bytes: &[u8]) -> Result<(), PluginError> {
        let v: Value = serde_json::from_slice(bytes).map_err(|e| {
            PluginError::new("invalid_request", format!("invalid settings category JSON: {e}"))
        })?;
        let map = v.as_object().cloned().ok_or_else(|| {
            PluginError::new("invalid_request", "settings category must be a JSON object")
        })?;
        self.save_raw(plugin_id, &map)
    }
}

pub fn find_field<'a>(fields: &'a [SettingField], key: &str) -> Option<&'a SettingField> {
    let (head, rest) = match key.split_once('.') {
        Some((h, r)) => (h, Some(r)),
        None => (key, None),
    };
    let f = fields.iter().find(|f| f.key == head)?;
    match rest {
        None => Some(f),
        Some(r) => find_field(&f.fields, r),
    }
}

fn insert_defaults(out: &mut Map<String, Value>, f: &SettingField) {
    if f.kind == SettingKind::Group {
        let mut group = Map::new();
        for child in &f.fields {
            insert_defaults(&mut group, child);
        }
        out.insert(f.key.clone(), Value::Object(group));
    } else if !out.contains_key(&f.key) {
        out.insert(f.key.clone(), f.default.clone());
    }
}

fn mask_fields(values: &mut Map<String, Value>, fields: &[SettingField]) {
    for f in fields {
        if let Some(v) = values.get_mut(&f.key) {
            if f.kind == SettingKind::Group {
                if let Some(obj) = v.as_object_mut() {
                    mask_fields(obj, &f.fields);
                }
            } else if f.secret || f.kind == SettingKind::Secret {
                if v.as_str().is_some_and(|s| !s.is_empty()) {
                    *v = Value::String("********".into());
                }
            }
        }
    }
}

pub fn validate_value(field: &SettingField, value: &Value) -> Result<(), PluginError> {
    let bad = |msg: String| Err(PluginError::new("invalid_request", msg));
    match field.kind {
        SettingKind::String | SettingKind::Text | SettingKind::Path | SettingKind::Secret => {
            if !value.is_string() {
                return bad(format!("setting `{}` must be a string", field.key));
            }
        }
        SettingKind::Bool => {
            if !value.is_boolean() {
                return bad(format!("setting `{}` must be a boolean", field.key));
            }
        }
        SettingKind::Integer => {
            if !value.is_i64() && !value.is_u64() {
                return bad(format!("setting `{}` must be an integer", field.key));
            }
        }
        SettingKind::Number => {
            if !value.is_number() {
                return bad(format!("setting `{}` must be a number", field.key));
            }
        }
        SettingKind::Enum => {
            let Some(s) = value.as_str() else {
                return bad(format!("setting `{}` must be a string option", field.key));
            };
            if !field.options.iter().any(|o| o == s) {
                return bad(format!(
                    "setting `{}` must be one of {:?}",
                    field.key, field.options
                ));
            }
        }
        SettingKind::List => {
            if !value.is_array() {
                return bad(format!("setting `{}` must be a list", field.key));
            }
        }
        SettingKind::Map => {
            if !value.is_object() {
                return bad(format!("setting `{}` must be a map", field.key));
            }
        }
        SettingKind::Group => {
            let Some(obj) = value.as_object() else {
                return bad(format!("setting `{}` must be a group object", field.key));
            };
            for (k, v) in obj {
                let child = find_field(&field.fields, k).ok_or_else(|| {
                    PluginError::new(
                        "invalid_request",
                        format!("unknown setting `{}.{k}`", field.key),
                    )
                })?;
                validate_value(child, v)?;
            }
        }
    }
    Ok(())
}

fn set_dotted(map: &mut Map<String, Value>, key: &str, value: Value) {
    if let Some((head, rest)) = key.split_once('.') {
        let entry = map
            .entry(head.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(obj) = entry.as_object_mut() {
            set_dotted(obj, rest, value);
        }
    } else {
        map.insert(key.to_string(), value);
    }
}

fn lookup_dotted<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    if let Some((head, rest)) = key.split_once('.') {
        lookup_dotted(map.get(head)?.as_object()?, rest)
    } else {
        map.get(key)
    }
}

/// Validate/serialize settings values for masking in logs.
pub fn scrub_secrets(value: &Value, schema: Option<&SettingsSchema>) -> Value {
    let mut v = value.clone();
    if let (Some(schema), Some(obj)) = (schema, v.as_object_mut()) {
        mask_fields(obj, &schema.fields);
    } else if schema.is_none() {
        if let Some(obj) = v.as_object_mut() {
            for (k, val) in obj.iter_mut() {
                if k.to_ascii_lowercase().contains("secret")
                    || k.to_ascii_lowercase().contains("token")
                    || k.to_ascii_lowercase().contains("api_key")
                    || k.to_ascii_lowercase().contains("password")
                {
                    *val = json!("********");
                }
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> SettingsSchema {
        SettingsSchema {
            plugin_id: "org.example.x".into(),
            fields: vec![
                SettingField {
                    key: "greeting".into(),
                    label: "Greeting".into(),
                    description: String::new(),
                    kind: SettingKind::String,
                    default: json!("hello"),
                    secret: false,
                    options: vec![],
                    fields: vec![],
                },
                SettingField {
                    key: "secret".into(),
                    label: "Secret".into(),
                    description: String::new(),
                    kind: SettingKind::Secret,
                    default: json!(""),
                    secret: true,
                    options: vec![],
                    fields: vec![],
                },
            ],
        }
    }

    #[test]
    fn defaults_validation_persistence_and_masking() {
        let base = std::env::temp_dir().join(format!("tarpi-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let store = PluginSettingsStore::new(base.clone());
        let s = schema();
        assert_eq!(store.get("org.example.x", Some(&s), "greeting").unwrap(), json!("hello"));
        assert!(store.set("org.example.x", Some(&s), "greeting", json!(1)).is_err());
        assert!(store.set("org.example.x", Some(&s), "missing", json!("x")).is_err());
        store.set("org.example.x", Some(&s), "secret", json!("tok")).unwrap();
        assert_eq!(store.get("org.example.x", Some(&s), "secret").unwrap(), json!("tok"));
        let masked = store.masked_values("org.example.x", Some(&s));
        assert_eq!(masked["secret"], json!("********"));
        // Survives a fresh store instance (file persisted).
        let store2 = PluginSettingsStore::new(base.clone());
        assert_eq!(store2.get("org.example.x", Some(&s), "secret").unwrap(), json!("tok"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
