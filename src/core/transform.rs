#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform { pub pos: [f32; 3], pub rot: [f32; 3], pub scale: [f32; 3] }

impl Default for Transform { fn default() -> Self { Self { pos: [0.0; 3], rot: [0.0; 3], scale: [1.0; 3] } } }
