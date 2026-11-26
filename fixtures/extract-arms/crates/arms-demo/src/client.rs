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
}

/// Refreshes the local copy of an issue.
pub fn refresh(client: &Client, key: &str) {
    let _ = client.show(key);
}

/// Starts the daemon.
pub fn daemon_start(cfg: &Config) -> Result<u32, String> {
    Ok(cfg.sites.len() as u32)
}
