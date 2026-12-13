use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum PrimitiveKind {
    Box,
    Sphere,
    Cylinder,
    Plane,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TransformData {
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for TransformData {
    fn default() -> Self {
        Self { pos: [0.0; 3], rot: [0.0; 3], scale: [1.0; 3] }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProjectData {
    pub name: String,
    pub package_id: String,
    pub script_language: String,
}
