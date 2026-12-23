//! Shared source, history and LLVM IR support for the language extractors.

pub mod cdb_path;
pub mod config;
pub mod git;
pub mod history;
pub mod mono_ir;
pub mod par;
pub mod source;
pub mod source_input;

/// Parses a positive byte-size string such as `"24G"`, `"24576M"`, `"512MiB"`, `"1.5G"`, or
/// `"25769803776"`. Suffixes `K`/`M`/`G`/`T` (with optional `B` or `iB`, case-insensitive) use
/// powers of 1024. Rejects zero, negative values, unknown suffixes, and overflow.
pub fn parse_byte_size(raw: &str) -> Result<u64, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("size must not be empty".into());
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let (num, unit_raw) = s.split_at(split);
    if num.is_empty() {
        return Err(format!("invalid size `{raw}`: missing number"));
    }
    let unit = unit_raw.trim().to_ascii_lowercase();
    let mult: u64 = match unit.as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        "t" | "tb" | "tib" => 1024 * 1024 * 1024 * 1024,
        _ => return Err(format!("invalid size `{raw}`: unknown unit `{unit_raw}`")),
    };
    let bytes = if let Some((whole_s, frac_s)) = num.split_once('.') {
        if mult == 1 || whole_s.is_empty() || frac_s.is_empty() || frac_s.contains('.') {
            return Err(format!("invalid size `{raw}`"));
        }
        let whole: u64 = whole_s
            .parse()
            .map_err(|_| format!("invalid size `{raw}`: number overflow"))?;
        let base = whole
            .checked_mul(mult)
            .ok_or_else(|| format!("invalid size `{raw}`: byte count overflow"))?;
        let frac_len = frac_s.len().min(9);
        let frac_num: u128 = frac_s[..frac_len]
            .parse()
            .map_err(|_| format!("invalid size `{raw}`"))?;
        let denom = 10u128.pow(frac_len as u32);
        let frac_bytes = u64::try_from(frac_num.saturating_mul(u128::from(mult)) / denom)
            .map_err(|_| format!("invalid size `{raw}`: byte count overflow"))?;
        base.checked_add(frac_bytes)
            .ok_or_else(|| format!("invalid size `{raw}`: byte count overflow"))?
    } else {
        let whole: u64 = num
            .parse()
            .map_err(|_| format!("invalid size `{raw}`: number overflow"))?;
        whole
            .checked_mul(mult)
            .ok_or_else(|| format!("invalid size `{raw}`: byte count overflow"))?
    };
    if bytes == 0 {
        return Err(format!("invalid size `{raw}`: must be greater than 0"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod size_tests {
    use super::parse_byte_size;

    #[test]
    fn parses_units_and_decimals() {
        assert_eq!(parse_byte_size("1024").unwrap(), 1024);
        assert_eq!(parse_byte_size("1024B").unwrap(), 1024);
        assert_eq!(parse_byte_size("64k").unwrap(), 64 * 1024);
        assert_eq!(parse_byte_size("512MiB").unwrap(), 512 * 1024 * 1024);
        assert_eq!(parse_byte_size("24G").unwrap(), 24 * 1024 * 1024 * 1024);
        assert_eq!(parse_byte_size("1.5G").unwrap(), 1536 * 1024 * 1024);
        assert_eq!(parse_byte_size(" 2tb ").unwrap(), 2u64 << 40);
    }

    #[test]
    fn rejects_invalid_and_zero_sizes() {
        for bad in [
            "",
            "0",
            "0G",
            "-4G",
            "1.5",
            "1.5B",
            "1..2G",
            "10X",
            "999999999999999T",
        ] {
            assert!(parse_byte_size(bad).is_err(), "expected error for {bad:?}");
        }
    }
}
