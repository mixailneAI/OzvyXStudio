use std::time::{SystemTime, UNIX_EPOCH};

pub fn generated_id(prefix: &str) -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{prefix}-{nanos}")
}
