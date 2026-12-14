use super::entity::Entity;

#[derive(Clone, Debug, Default)]
pub struct SceneGraph { pub entities: Vec<Entity> }

impl SceneGraph {
    pub fn find(&self, id: &str) -> Option<&Entity> {
        self.entities.iter().find(|entity| entity.id == id)
    }
}
