#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScriptLanguage { Lua, JavaScript, Python, RustWasm, CppWasm, GoWasm, KotlinWasm }

impl ScriptLanguage {
    pub fn parse(value: &str) -> Option<Self> {
        match value { "lua" => Some(Self::Lua), "javascript" => Some(Self::JavaScript),
            "python" => Some(Self::Python), "rust-wasm" => Some(Self::RustWasm),
            "cpp-wasm" => Some(Self::CppWasm), "go-wasm" => Some(Self::GoWasm),
            "kotlin-wasm" => Some(Self::KotlinWasm), _ => None }
    }
    pub fn extension(self) -> &'static str {
        match self { Self::Lua => "lua", Self::JavaScript => "js", Self::Python => "py",
            Self::RustWasm => "wat", Self::CppWasm => "cpp", Self::GoWasm => "go",
            Self::KotlinWasm => "kt" }
    }
}
