#![allow(dead_code)]

#[cfg(target_os = "android")]
mod generated_project {
    include!(concat!(env!("OUT_DIR"), "/generated_project.rs"));
}

#[path = "android_build.rs"]
mod android_build;
#[path = "main.rs"]
mod app;
