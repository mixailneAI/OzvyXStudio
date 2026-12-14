use std::path::{Component, Path};

pub fn validate_archive_path(path: &str) -> Result<(), String> {
    let path = Path::new(path);
    if path.components().any(|component| matches!(component, Component::ParentDir | Component::RootDir | Component::Prefix(_))) {
        return Err(format!("Unsafe archive path: {path:?}"));
    }
    Ok(())
}
