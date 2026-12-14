use super::transform::Transform;

#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub transform: Transform,
}
