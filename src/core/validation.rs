pub fn valid_entity_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-'|'_'|'.'))
}

pub fn valid_package_id(package: &str) -> bool {
    let parts: Vec<_> = package.split('.').collect();
    parts.len() >= 2 && parts.iter().all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric()))
}
