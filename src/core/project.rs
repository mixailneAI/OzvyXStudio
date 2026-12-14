use super::asset::AssetRecord;
use super::entity::Entity;

#[derive(Clone, Debug, Default)]
pub struct ProjectMetadata {
    pub name: String,
    pub package_id: String,
    pub script_language: String,
    pub entities: Vec<Entity>,
    pub assets: Vec<AssetRecord>,
}
