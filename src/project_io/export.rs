pub fn project_filename(name: &str) -> String {
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    format!("{}.ozvyx", safe.trim_matches('-').trim_matches('-'))
}
