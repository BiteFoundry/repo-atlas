use super::*;

pub(super) fn invalid(message: String) -> ToolCallResult {
    ToolCallResult::InvalidParams(message)
}

pub(super) fn text<'v>(args: &'v Args, key: &str) -> Result<Option<&'v str>, ToolCallResult> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(invalid(format!("`{key}` must be a string"))),
    }
}

pub(super) fn flag(args: &Args, key: &str) -> Result<bool, ToolCallResult> {
    match args.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(invalid(format!("`{key}` must be a boolean"))),
    }
}

pub(super) fn required<'v>(args: &'v Args, key: &str) -> Result<&'v str, ToolCallResult> {
    let given = text(args, key)?.filter(|t| !t.is_empty());
    given.ok_or_else(|| invalid(format!("`{key}` is required")))
}

pub(super) fn count(args: &Args, key: &str, default: usize) -> Result<usize, ToolCallResult> {
    match args.get(key) {
        None => Ok(default),
        // an empty page would answer hasMore with the same nextOffset forever
        Some(v) if key == "limit" && v.as_u64() == Some(0) => {
            Err(invalid(format!("`{key}` must be at least 1")))
        }
        Some(v) => v
            .as_u64()
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
            .ok_or_else(|| invalid(format!("`{key}` must be a non-negative integer"))),
    }
}
