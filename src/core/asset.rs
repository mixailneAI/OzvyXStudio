#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssetKind { Gltf, Texture, Audio, Wasm }

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetRecord { pub path: String, pub name: String, pub kind: AssetKind }
