//! A remote service.
use crate::config::Config;

#[derive(Default)]
pub struct Client;

impl Client {
    /// Sets the parent of an issue.
    pub fn set_parent(&self, key: &str, parent: &str) -> Result<String, String> {
        Ok(format!("{key}<{parent}"))
    }

    /// Edits the fields of an issue.
    pub fn edit_fields(&self, key: &str, text: &str) -> Result<usize, String> {
        Ok(key.len() + text.len())
    }

    /// Removes a label.
    pub fn remove_label(&self, id: &str, label: &str) -> Result<String, String> {
        Ok(format!("{id} -{label}"))
    }

    /// Adds labels.
    pub fn add_labels(&self, id: &str, labels: &[String]) -> Result<String, String> {
        Ok(format!("{id} +{}", labels.len()))
    }

    /// Stores a site record.
    pub fn upsert(&self, id: &str) -> Result<(), String> {
        let _ = id;
        Ok(())
    }

    /// Checks a site.
    pub fn check(&self, id: &str) -> Result<(), String> {
        let _ = id;
        Ok(())
    }

    /// Pushes a site.
    pub fn push(&self, id: &str) -> Result<(), String> {
        let _ = id;
        Ok(())
    }

    /// Shows an issue.
    pub fn show(&self, key: &str) -> Result<String, String> {
        Ok(key.to_string())
    }

    /// Moves an issue; the transition it took, if the service names one.
    pub fn transition(&self, key: &str, to: &str) -> Result<Option<String>, String> {
        Ok((!key.is_empty()).then(|| to.to_string()))
    }

    /// Creates an issue.
    pub fn create(&self, key: &str) -> Result<String, String> {
        Ok(key.to_string())
    }

    /// Assigns an issue.
    pub fn assign(&self, key: &str, who: &str) -> Result<(), String> {
        let _ = (key, who);
        Ok(())
    }

    /// Deletes an issue.
    pub fn delete(&self, key: &str) -> Result<(), String> {
        let _ = key;
        Ok(())
    }

    /// Downloads an attachment.
    pub fn download(&self, key: &str) -> Result<String, String> {
        Ok(format!("{key}.bin"))
    }

    /// Previews an edit.
    pub fn preview(&self, key: &str) -> Result<String, String> {
        Ok(format!("~{key}"))
    }

    /// Edits an issue.
    pub fn edit(&self, key: &str) -> Result<String, String> {
        Ok(key.to_string())
    }

    /// The cached copy of an issue.
    pub fn cached(&self, key: &str) -> String {
        key.to_string()
    }

    /// Fetches an issue.
    pub fn fetch(&self, key: &str) -> Result<String, String> {
        Ok(key.to_string())
    }

    /// The status of a site.
    pub fn status(&self, id: &str) -> Result<String, String> {
        Ok(id.to_string())
    }

    /// The usage of a site.
    pub fn usage(&self, id: &str) -> Result<usize, String> {
        Ok(id.len())
    }
}

/// Refreshes the local copy of an issue.
pub fn refresh(client: &Client, key: &str) {
    let _ = client.show(key);
}

/// Starts the daemon.
pub fn daemon_start(cfg: &Config) -> Result<u32, String> {
    Ok(cfg.sites.len() as u32)
}
