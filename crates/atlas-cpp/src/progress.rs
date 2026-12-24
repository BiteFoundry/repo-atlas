//! Live JSONL progress event sink for C/C++ builds (Lane 3).

/// Thread-safe JSONL event sink (implemented in Lane 3).
#[derive(Debug, Default)]
pub struct ProgressSink;

/// Drives the existing stderr parse progress ticker and (when present) emits JSONL events.
pub(crate) fn parse_ticker<'a>(
    total: usize,
    _sink: Option<&'a ProgressSink>,
) -> Box<dyn FnMut(bool) + 'a> {
    Box::new(crate::cache::progress(total))
}
