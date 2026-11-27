use serde::{Deserialize, Deserializer, Serialize};

#[derive(Serialize, Deserialize, Default)]
pub struct Note(pub String);

impl Note {
    pub fn is_blank(&self) -> bool {
        self.0.trim().is_empty()
    }
}

/// any string, trimmed
pub fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Note, D::Error> {
    Ok(Note(String::deserialize(d)?.trim().to_string()))
}
