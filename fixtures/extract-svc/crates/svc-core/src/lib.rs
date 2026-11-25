//! Stock counts shared by the gRPC server and the web front.
use std::collections::HashMap;
use std::sync::Mutex;

/// Units on hand per SKU.
#[derive(Default)]
pub struct Stock {
    units: Mutex<HashMap<String, u32>>,
}

impl Stock {
    /// Units on hand for a SKU, 0 when it is unknown.
    pub fn units(&self, sku: &str) -> u32 {
        self.units.lock().expect("stock").get(sku).copied().unwrap_or(0)
    }

    /// Takes units out when enough are left, and returns what is left.
    pub fn take(&self, sku: &str, n: u32) -> Result<u32, String> {
        check_sku(sku)?;
        let mut units = self.units.lock().expect("stock");
        let have = units.entry(sku.to_string()).or_default();
        if *have < n {
            return Err(format!("{sku}: {have} left"));
        }
        *have -= n;
        Ok(*have)
    }

    /// Puts units back on the shelf and returns how many there are now.
    pub fn add(&self, sku: &str, n: u32) -> u32 {
        let mut units = self.units.lock().expect("stock");
        let have = units.entry(sku.to_string()).or_default();
        *have += n;
        *have
    }

    /// Units on hand over all SKUs.
    pub fn total(&self) -> u32 {
        self.units.lock().expect("stock").values().sum()
    }
}

/// Checks a SKU: letters, digits and dashes.
pub fn check_sku(sku: &str) -> Result<(), String> {
    if sku.is_empty() || !sku.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(format!("bad sku {sku:?}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taking_more_than_is_left_fails() {
        let s = Stock::default();
        assert!(s.take("a-1", 1).is_err());
    }
}
