use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=OZVYX_PROJECT_BUNDLE");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"));
    let generated = match env::var_os("OZVYX_PROJECT_BUNDLE") {
        Some(source) => {
            let source = PathBuf::from(source);
            println!("cargo:rerun-if-changed={}", source.display());
            fs::copy(&source, output.join("ozvyx-project.ozvyx"))
                .unwrap_or_else(|error| panic!("cannot embed {}: {error}", source.display()));
            "pub const EMBEDDED_PROJECT: Option<&[u8]> = Some(include_bytes!(\"ozvyx-project.ozvyx\"));\n"
        }
        None => "pub const EMBEDDED_PROJECT: Option<&[u8]> = None;\n",
    };
    fs::write(output.join("generated_project.rs"), generated)
        .expect("write generated project binding");
}
