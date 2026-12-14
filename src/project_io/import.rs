pub fn normalize_import_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches("./").to_string()
}
