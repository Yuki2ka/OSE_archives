//! Ports originals_store.py and AttachmentStore atomic JSON logic to Rust.
//! Handles serialized state persistence for file attachments.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attachment {
    pub path: String,
    pub message_id: String,
    pub mode: String,
    pub anchor: usize,
    pub full_text: String,
    pub disk_digest: String,
    pub padded: bool,
}

#[derive(Serialize, Deserialize)]
struct StorePayload {
    pub version: usize,
    pub records: Vec<Attachment>,
}

#[derive(Clone, Debug)]
pub struct AttachmentStore {
    state_path: Option<PathBuf>,
    records: Arc<Mutex<HashMap<String, Attachment>>>,
}

impl AttachmentStore {
    pub fn new(state_path: Option<PathBuf>) -> Self {
        let records = Arc::new(Mutex::new(HashMap::new()));
        let store = Self {
            state_path,
            records: records.clone(),
        };
        store.load();
        store
    }

    fn key(path: &str, message_id: &str) -> String {
        format!("{}|{}", message_id, path)
    }

    pub fn get(&self, path: &str, message_id: &str) -> Option<Attachment> {
        let records = self.records.lock().unwrap();
        records.get(&Self::key(path, message_id)).cloned()
    }

    pub fn put(&self, record: Attachment) {
        {
            let mut records = self.records.lock().unwrap();
            let key = Self::key(&record.path, &record.message_id);
            records.insert(key, record);
        }
        self.save();
    }

    pub fn delete(&self, path: &str, message_id: &str) {
        {
            let mut records = self.records.lock().unwrap();
            records.remove(&Self::key(path, message_id));
        }
        self.save();
    }

    pub fn all(&self) -> Vec<Attachment> {
        let records = self.records.lock().unwrap();
        records.values().cloned().collect()
    }

    pub fn clear(&self) {
        {
            let mut records = self.records.lock().unwrap();
            records.clear();
        }
        self.save();
    }

    pub fn rename_message(&self, old_id: &str, new_id: &str) -> usize {
        if old_id == new_id {
            return 0;
        }
        let mut moved = 0usize;
        {
            let mut records = self.records.lock().unwrap();
            let keys: Vec<String> = records.keys().cloned().collect();
            for key in keys {
                if key.starts_with(&format!("{}|", old_id)) {
                    if let Some(mut record) = records.remove(&key) {
                        record.message_id = new_id.to_string();
                        let new_key = Self::key(&record.path, new_id);
                        records.insert(new_key, record);
                        moved += 1;
                    }
                }
            }
        }
        if moved > 0 {
            self.save();
        }
        moved
    }

    fn load(&self) {
        let path = match &self.state_path {
            Some(p) => p,
            None => return,
        };
        if !path.exists() {
            return;
        }
        if let Ok(content) = fs::read_to_string(path) {
            if let Ok(payload) = serde_json::from_str::<StorePayload>(&content) {
                let mut records = self.records.lock().unwrap();
                for r in payload.records {
                    let key = Self::key(&r.path, &r.message_id);
                    records.insert(key, r);
                }
            }
        }
    }

    fn save(&self) {
        let path = match &self.state_path {
            Some(p) => p,
            None => return,
        };
        let payload = {
            let records = self.records.lock().unwrap();
            StorePayload {
                version: 1,
                records: records.values().cloned().collect(),
            }
        };
        if let Ok(content) = serde_json::to_string_pretty(&payload) {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            // Atomic save using temporary file
            let tmp_name = format!(".{}.tmp", path.file_name().unwrap_or_default().to_string_lossy());
            let tmp_path = path.with_file_name(tmp_name);
            if fs::write(&tmp_path, content).is_ok() {
                let _ = fs::rename(tmp_path, path);
            }
        }
    }
}
