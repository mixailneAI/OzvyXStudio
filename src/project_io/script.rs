pub fn script_path(entity_id: &str, language: &str) -> String {
    let extension = match language { "lua"=>"lua", "javascript"=>"js", "python"=>"py", "kotlin-wasm"=>"kt", "cpp-wasm"=>"cpp", "go-wasm"=>"go", _=>"wasm" };
    format!("scripts/{entity_id}.{extension}")
}
