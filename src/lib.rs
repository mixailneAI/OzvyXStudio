pub mod model;
pub mod core;
pub mod project_io;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_language_is_supported_by_core_adapter() {
        assert_eq!(core::script::ScriptLanguage::parse("kotlin-wasm"), Some(core::script::ScriptLanguage::KotlinWasm));
    }

    #[test]
    fn archive_paths_reject_parent_traversal() {
        assert!(project_io::archive::validate_archive_path("../scene.json").is_err());
        assert!(project_io::archive::validate_archive_path("assets/model.glb").is_ok());
    }

    #[test]
    fn project_filename_is_safe() {
        assert_eq!(project_io::export::project_filename("My Arena"), "my-arena.ozvyx");
    }
}
