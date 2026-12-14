pub fn is_gltf_asset(path: &str) -> bool {
    matches!(path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str(), "gltf"|"glb")
}
