#[path = "../android_build.rs"]
mod android_build;

use std::{env, path::PathBuf, process};

fn main() {
    if let Err(error) = run() {
        eprintln!("ozvyx: {error}");
        process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("build") => {
            let mut project = None;
            let mut name = None;
            let mut package_id = None;
            let mut version = None;
            let mut icon = None;
            let mut output = None;
            while let Some(argument) = args.next() {
                match argument.as_str() {
                    "--name" => name = Some(args.next().ok_or("--name requires a value")?),
                    "--package-id" => {
                        package_id = Some(args.next().ok_or("--package-id requires a value")?)
                    }
                    "--version" => version = Some(args.next().ok_or("--version requires a value")?),
                    "--icon" => {
                        icon = Some(PathBuf::from(args.next().ok_or("--icon requires a path")?))
                    }
                    "--output" => {
                        output = Some(PathBuf::from(
                            args.next().ok_or("--output requires a path")?,
                        ))
                    }
                    "--help" | "-h" => {
                        print_usage();
                        return Ok(());
                    }
                    value if value.starts_with('-') => {
                        return Err(format!("unknown option: {value}").into());
                    }
                    value if project.is_none() => project = Some(PathBuf::from(value)),
                    value => return Err(format!("unexpected argument: {value}").into()),
                }
            }
            let project = project.unwrap_or_else(|| PathBuf::from("project.ozvyx"));
            let config = android_build::BuildConfig::from_project(
                &project, name, package_id, version, icon, output,
            )?;
            android_build::build_apk(&config, |line| println!("{line}"))?;
            println!("APK: {}", config.output.display());
            Ok(())
        }
        _ => {
            print_usage();
            Err("expected the `build` command".into())
        }
    }
}

fn print_usage() {
    println!(
        "OzvyX Android builder\n\
         Usage: ozvyx build [project.ozvyx] [--name NAME] [--package-id ID] \\\n\
         \t[--version X.Y.Z] [--icon icon.png] [--output path.apk]"
    );
}
