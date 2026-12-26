//! What the certificate of an HTTPS server says, and why one is refused. Issue #3.

/// When the certificate `der` ends, in milliseconds since the Unix epoch; `None` when it cannot be read.
pub fn expires_at(_der: &[u8]) -> Option<i64> {
    None
}

/// Why no secure connection could be made to `host`, in plain words.
pub fn reason(host: &str, _error: &std::io::Error) -> String {
    format!("No secure connection could be made to {host}.")
}
