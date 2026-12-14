pub const PROJECT_FORMAT_VERSION: u32 = 1;
pub fn is_supported(version: u32) -> bool { version == PROJECT_FORMAT_VERSION }
