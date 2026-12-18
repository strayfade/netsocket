use crate::config::Settings;
use parking_lot::Mutex;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const STORE_FILE: &str = "overlay-settings.json";

pub struct Store {
    path: PathBuf,
    dir: PathBuf,
    doc: Arc<Mutex<serde_json::Map<String, Value>>>,
}

impl Clone for Store {
    fn clone(&self) -> Self {
        Self {
            path: self.path.clone(),
            dir: self.dir.clone(),
            doc: self.doc.clone(),
        }
    }
}

impl Store {
    pub fn load() -> Self {
        let dir = default_data_dir();
        let path = dir.join(STORE_FILE);
        let mut doc = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        let settings = doc
            .get("settings")
            .cloned()
            .and_then(|value| serde_json::from_value::<Settings>(value).ok())
            .unwrap_or_default();
        let mut settings = Settings::from_saved(settings);
        settings.ensure_device_id();
        settings.ensure_identity_keys();
        doc.insert(
            "settings".to_string(),
            serde_json::to_value(&settings).unwrap_or(Value::Null),
        );
        let store = Self {
            path,
            dir,
            doc: Arc::new(Mutex::new(doc)),
        };
        let _ = store.flush();
        store
    }

    pub fn settings(&self) -> Settings {
        self.doc
            .lock()
            .get("settings")
            .cloned()
            .and_then(|value| serde_json::from_value::<Settings>(value).ok())
            .unwrap_or_default()
    }

    pub fn set_settings(&self, settings: &Settings) -> Result<(), String> {
        let mut doc = self.doc.lock();
        doc.insert(
            "settings".to_string(),
            serde_json::to_value(settings).map_err(|e| e.to_string())?,
        );
        drop(doc);
        self.flush()
    }

    pub fn set_settings_keep_identity(&self, mut next: Settings) -> Result<Settings, String> {
        let existing = self.settings();
        if next.deviceId.trim().is_empty() {
            next.deviceId = existing.deviceId.clone();
        }
        if next.identityPublicKey.trim().is_empty() || next.identityPrivateKey.trim().is_empty() {
            next.identityPublicKey = existing.identityPublicKey.clone();
            next.identityPrivateKey = existing.identityPrivateKey.clone();
        }
        if next.pinnedServerIdentityPublicKey.trim().is_empty() {
            next.pinnedServerIdentityPublicKey = existing.pinnedServerIdentityPublicKey.clone();
        }
        let mut safe = Settings::from_saved(next);
        safe.ensure_device_id();
        safe.ensure_identity_keys();
        self.set_settings(&safe)?;
        Ok(safe)
    }

    pub fn get_value(&self, key: &str) -> Option<Value> {
        self.doc.lock().get(key).cloned()
    }

    pub fn set_value(&self, key: &str, value: Value) -> Result<(), String> {
        self.doc.lock().insert(key.to_string(), value);
        self.flush()
    }

    pub fn remove_value(&self, key: &str) -> Result<(), String> {
        self.doc.lock().remove(key);
        self.flush()
    }

    pub fn data_dir(&self) -> &Path {
        &self.dir
    }

    fn flush(&self) -> Result<(), String> {
        let text = {
            let doc = self.doc.lock();
            serde_json::to_string_pretty(&Value::Object(doc.clone())).map_err(|e| e.to_string())?
        };
        let _ = fs::create_dir_all(&self.dir);
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, text).map_err(|e| e.to_string())?;
        if fs::rename(&tmp, &self.path).is_err() {
            fs::copy(&tmp, &self.path).map_err(|e| e.to_string())?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }
}

pub fn default_data_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("com.netsocket.overlay");
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_store_values() {
        let dir = std::env::temp_dir().join(format!("ns-overlay-store-{}", uuid::Uuid::new_v4()));
        let path = dir.join(STORE_FILE);
        fs::create_dir_all(&dir).unwrap();
        let store = Store {
            path: path.clone(),
            dir: dir.clone(),
            doc: Arc::new(Mutex::new(serde_json::Map::new())),
        };
        store.set_value("hello", serde_json::json!({"a": 1})).unwrap();
        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["hello"]["a"], 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
