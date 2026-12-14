pub fn manifest_json(name: &str, package: &str, version: &str) -> serde_json::Value {
    serde_json::json!({"name": name, "package_id": package, "version": version, "format_version": 1})
}
