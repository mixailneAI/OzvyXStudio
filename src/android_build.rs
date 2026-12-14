use serde_json::Value;
use std::{
    env, fs,
    io::{BufRead, BufReader},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};
use zip::ZipArchive;

pub struct BuildConfig {
    pub project: PathBuf,
    pub app_name: String,
    pub package_id: String,
    pub version: String,
    pub version_code: u32,
    pub icon: Option<PathBuf>,
    pub output: PathBuf,
}

impl BuildConfig {
    pub fn from_project(
        project: &Path,
        app_name: Option<String>,
        package_id: Option<String>,
        version: Option<String>,
        icon: Option<PathBuf>,
        output: Option<PathBuf>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let project = project.canonicalize()?;
        let file = fs::File::open(&project)?;
        let mut archive = ZipArchive::new(file)?;
        let scene: Value = {
            let mut entry = archive.by_name("scene.json")?;
            serde_json::from_reader(&mut entry)?
        };
        let metadata: Value = {
            let mut entry = archive.by_name("project.json")?;
            serde_json::from_reader(&mut entry)?
        };
        let archive_name = metadata
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| scene.get("name").and_then(Value::as_str))
            .unwrap_or("OzVyX Game");
        let archive_id = metadata
            .get("packageId")
            .and_then(Value::as_str)
            .or_else(|| scene.get("package_id").and_then(Value::as_str))
            .unwrap_or("com.ozvyx.game");
        let app_name = app_name.unwrap_or_else(|| archive_name.to_owned());
        let package_id = package_id.unwrap_or_else(|| archive_id.to_owned());
        validate_app_name(&app_name)?;
        validate_package_id(&package_id)?;
        let version = version.unwrap_or_else(|| "1.0.0".to_owned());
        let version_code = version_code(&version)?;
        let icon = icon.map(|path| path.canonicalize()).transpose()?;
        if let Some(icon_path) = &icon {
            let mut file = fs::File::open(icon_path)?;
            use std::io::Read;
            let mut signature = [0; 8];
            file.read_exact(&mut signature)?;
            if signature != *b"\x89PNG\r\n\x1a\n" {
                return Err("Android app icon must be a valid PNG file".into());
            }
        }

        if let Some(assets) = scene.get("assets").and_then(Value::as_array) {
            for asset in assets {
                let path = asset
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or("Project asset is missing a string path")?;
                validate_archive_path(path)?;
                archive.by_name(&format!("assets/{path}"))?;
            }
        }

        let output = output.unwrap_or_else(|| {
            PathBuf::from("dist").join(format!("{}-debug.apk", package_id.replace('.', "-")))
        });
        if output.extension().and_then(|extension| extension.to_str()) != Some("apk") {
            return Err("Android output path must use the .apk extension".into());
        }
        Ok(Self {
            project,
            app_name,
            package_id,
            version,
            version_code,
            icon,
            output,
        })
    }
}

pub fn build_apk(
    config: &BuildConfig,
    mut log: impl FnMut(&str),
) -> Result<(), Box<dyn std::error::Error>> {
    check_toolchain(&mut log)?;
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let stage = manifest
        .join("target/ozvyx-android")
        .join(config.package_id.replace('.', "-"));
    copy_template(&manifest.join("android-template"), &stage)?;
    replace_file(
        &stage.join("app/build.gradle"),
        &[
            ("__PACKAGE_ID__", &config.package_id),
            ("__VERSION_NAME__", &config.version),
            ("__VERSION_CODE__", &config.version_code.to_string()),
        ],
    )?;
    replace_file(
        &stage.join("app/src/main/AndroidManifest.xml"),
        &[(
            "__ICON_RESOURCE__",
            if config.icon.is_some() {
                "@mipmap/ic_launcher"
            } else {
                "@drawable/ic_launcher"
            },
        )],
    )?;
    write_app_name(
        &stage.join("app/src/main/res/values/strings.xml"),
        &config.app_name,
    )?;
    if let Some(icon) = &config.icon {
        let icon_dir = stage.join("app/src/main/res/mipmap-xxxhdpi");
        fs::create_dir_all(&icon_dir)?;
        fs::copy(icon, icon_dir.join("ic_launcher.png"))?;
    }
    log(&format!("Project: {}", config.project.display()));
    log(&format!("Package: {}", config.package_id));
    log("Building Rust Android shared library (arm64-v8a)...");

    let jni_libs = stage.join("app/src/main/jniLibs");
    fs::create_dir_all(&jni_libs)?;
    let mut cargo = Command::new("cargo");
    cargo
        .current_dir(&manifest)
        .args(["ndk", "-t", "arm64-v8a", "-P", "26", "-o"])
        .arg(&jni_libs)
        .arg("build")
        .args(["--lib", "--release", "--manifest-path"])
        .arg(manifest.join("Cargo.toml"))
        .env("OZVYX_PROJECT_BUNDLE", &config.project)
        .env("CARGO_PROFILE_RELEASE_INCREMENTAL", "true");
    run_streamed(cargo, "cargo ndk", &mut log)?;

    log("Packaging debug APK with Gradle...");
    let mut gradle = Command::new("gradle");
    gradle
        .current_dir(&stage)
        .args(["--build-cache", "assembleDebug"]);
    run_streamed(gradle, "Gradle", &mut log)?;

    let apk = stage.join("app/build/outputs/apk/debug/app-debug.apk");
    if !apk.is_file() {
        return Err(format!(
            "Gradle succeeded but APK was not created at {}",
            apk.display()
        )
        .into());
    }
    if let Some(parent) = config
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    fs::copy(&apk, &config.output)?;
    log(&format!("APK ready: {}", config.output.display()));
    Ok(())
}

fn check_toolchain(log: &mut impl FnMut(&str)) -> Result<(), Box<dyn std::error::Error>> {
    let sdk = env::var_os("ANDROID_SDK_ROOT")
        .or_else(|| env::var_os("ANDROID_HOME"))
        .map(PathBuf::from)
        .ok_or("Android SDK not found. Set ANDROID_SDK_ROOT to the SDK directory.")?;
    if !sdk.is_dir() {
        return Err(format!("Android SDK directory does not exist: {}", sdk.display()).into());
    }
    if !sdk.join("platforms/android-35").is_dir() {
        return Err(format!(
            "Android SDK platform 35 is missing under {}. Install platform-tools, platforms;android-35 and build-tools;35.0.0.",
            sdk.display()
        ).into());
    }
    if !sdk.join("build-tools/35.0.0").is_dir() {
        return Err(format!(
            "Android build-tools 35.0.0 are missing under {}.",
            sdk.display()
        )
        .into());
    }
    let ndk = env::var_os("ANDROID_NDK_ROOT")
        .or_else(|| env::var_os("ANDROID_NDK_HOME"))
        .map(PathBuf::from)
        .or_else(|| {
            fs::read_dir(sdk.join("ndk"))
                .ok()?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .max()
        })
        .ok_or("Android NDK not found. Install NDK side-by-side or set ANDROID_NDK_ROOT.")?;
    if !ndk.is_dir() {
        return Err(format!("Android NDK directory does not exist: {}", ndk.display()).into());
    }
    check_command("cargo", &["ndk", "--version"], "cargo-ndk")?;
    check_gradle()?;
    check_java()?;
    let targets = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()
        .map_err(|_| "rustup is required to build the Android Rust target")?;
    if !targets.status.success()
        || !String::from_utf8_lossy(&targets.stdout)
            .lines()
            .any(|line| line == "aarch64-linux-android")
    {
        return Err(
            "Rust Android target is missing. Run `rustup target add aarch64-linux-android`.".into(),
        );
    }
    log(&format!("Android SDK: {}", sdk.display()));
    log(&format!("Android NDK: {}", ndk.display()));
    Ok(())
}

fn check_gradle() -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new("gradle")
        .arg("--version")
        .output()
        .map_err(|_| "Gradle 8.9 through 8.x must be available on PATH")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = stdout
        .lines()
        .find_map(|line| line.trim().strip_prefix("Gradle "))
        .ok_or("Cannot read the installed Gradle version")?;
    let (major, minor) = parse_version_pair(version)?;
    if !output.status.success() || major != 8 || minor < 9 {
        return Err(format!("Gradle 8.9 through 8.x is required; found {version}.").into());
    }
    Ok(())
}

fn check_java() -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new("java")
        .arg("-version")
        .output()
        .map_err(|_| "Java 17 must be available on PATH")?;
    let version = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let major = version
        .split('"')
        .nth(1)
        .and_then(|value| value.split('.').next())
        .and_then(|value| value.parse::<u32>().ok());
    if !output.status.success() || major.is_none_or(|major| !(17..=22).contains(&major)) {
        return Err("Java 17 through 22 is supported by this Android Gradle toolchain.".into());
    }
    Ok(())
}

fn parse_version_pair(version: &str) -> Result<(u32, u32), Box<dyn std::error::Error>> {
    let mut parts = version.split('.');
    let major = parts.next().ok_or("Invalid Gradle version")?.parse()?;
    let minor = parts
        .next()
        .ok_or("Invalid Gradle version")?
        .split(|character: char| !character.is_ascii_digit())
        .next()
        .ok_or("Invalid Gradle version")?
        .parse()?;
    Ok((major, minor))
}

fn check_command(
    program: &str,
    args: &[&str],
    required: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(program).args(args).output();
    match output {
        Ok(output) if output.status.success() => Ok(()),
        Ok(_) | Err(_) => {
            Err(format!("{required} is required and must be available on PATH.").into())
        }
    }
}

fn run_streamed(
    mut command: Command,
    name: &str,
    log: &mut impl FnMut(&str),
) -> Result<(), Box<dyn std::error::Error>> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().ok_or("Missing child stdout")?;
    let stderr = child.stderr.take().ok_or("Missing child stderr")?;
    let (sender, receiver) = mpsc::channel::<String>();
    let stdout_sender = sender.clone();
    let stdout_thread = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => {
                    if stdout_sender.send(line).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = stdout_sender.send(format!("stdout read error: {error}"));
                    break;
                }
            }
        }
    });
    let stderr_thread = thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            match line {
                Ok(line) => {
                    if sender.send(line).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = sender.send(format!("stderr read error: {error}"));
                    break;
                }
            }
        }
    });
    for line in receiver {
        log(&line);
    }
    let status = child.wait()?;
    stdout_thread
        .join()
        .map_err(|_| format!("{name} stdout reader panicked"))?;
    stderr_thread
        .join()
        .map_err(|_| format!("{name} stderr reader panicked"))?;
    if !status.success() {
        return Err(format!("{name} exited with status {status}").into());
    }
    Ok(())
}

fn copy_template(source: &Path, destination: &Path) -> Result<(), Box<dyn std::error::Error>> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_template(&entry.path(), &target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn replace_file(
    path: &Path,
    replacements: &[(&str, &str)],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut text = fs::read_to_string(path)?;
    for (from, to) in replacements {
        text = text.replace(from, to);
    }
    if text.contains("__PACKAGE_ID__")
        || text.contains("__VERSION_NAME__")
        || text.contains("__VERSION_CODE__")
        || text.contains("__ICON_RESOURCE__")
    {
        return Err(format!(
            "Unresolved Android template placeholders in {}",
            path.display()
        )
        .into());
    }
    fs::write(path, text)?;
    Ok(())
}

fn write_app_name(path: &Path, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let escaped = name
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;");
    fs::write(
        path,
        format!("<resources>\n    <string name=\"app_name\">{escaped}</string>\n</resources>\n"),
    )?;
    Ok(())
}

fn validate_app_name(name: &str) -> Result<(), Box<dyn std::error::Error>> {
    if name.trim().is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err("App name must be 1-80 printable characters".into());
    }
    Ok(())
}

fn validate_package_id(package: &str) -> Result<(), Box<dyn std::error::Error>> {
    let valid = package.split('.').all(|part| {
        !part.is_empty()
            && part
                .chars()
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && part
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
    });
    if !valid {
        return Err("Package ID must be dot-separated Android identifier segments".into());
    }
    Ok(())
}

fn version_code(version: &str) -> Result<u32, Box<dyn std::error::Error>> {
    let parts = version.split('.').collect::<Vec<_>>();
    if !(1..=3).contains(&parts.len()) || parts.iter().any(|part| part.parse::<u32>().is_err()) {
        return Err("Version must contain one to three dot-separated non-negative integers".into());
    }
    let mut values = [0_u32; 3];
    for (index, part) in parts.iter().enumerate() {
        values[index] = part.parse()?;
    }
    let minor = values[1]
        .checked_mul(1_000)
        .ok_or("Version is too large for Android versionCode")?;
    if values[1] > 999 || values[2] > 999 {
        return Err("Version minor and patch values must be between 0 and 999".into());
    }
    let code = values[0]
        .checked_mul(1_000_000)
        .and_then(|code| code.checked_add(minor))
        .and_then(|code| code.checked_add(values[2]))
        .ok_or("Version is too large for Android versionCode")?;
    if code > 2_100_000_000 {
        return Err("Android versionCode cannot exceed 2,100,000,000".into());
    }
    Ok(code)
}

fn validate_archive_path(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let relative = Path::new(path);
    if path.is_empty()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!("Unsafe asset path in project archive: {path}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn package_ids_reject_path_and_invalid_segments() {
        assert!(validate_package_id("com.ozvyx.game").is_ok());
        assert!(validate_package_id("com.ozvyx..game").is_err());
        assert!(validate_package_id("../escape").is_err());
        assert!(validate_package_id("9invalid.package").is_err());
    }

    #[test]
    fn version_code_is_stable_and_rejects_invalid_versions() {
        assert_eq!(version_code("1.2.3").unwrap(), 1_002_003);
        assert_eq!(version_code("2").unwrap(), 2_000_000);
        assert!(version_code("1.2.3.4").is_err());
        assert!(version_code("1.x").is_err());
        assert!(version_code("1.1000.0").is_err());
        assert!(version_code("3000.0.0").is_err());
    }

    #[test]
    fn gradle_version_parser_accepts_supported_releases() {
        assert_eq!(parse_version_pair("8.9").unwrap(), (8, 9));
        assert_eq!(parse_version_pair("8.14.2").unwrap(), (8, 14));
        assert!(parse_version_pair("unknown").is_err());
    }

    #[test]
    fn asset_paths_cannot_escape_the_project_bundle() {
        assert!(validate_archive_path("ozvyx/asset.wav").is_ok());
        assert!(validate_archive_path("../outside").is_err());
        assert!(validate_archive_path("/absolute/file").is_err());
    }

    #[test]
    fn project_metadata_populates_apk_defaults() {
        let project_path =
            env::temp_dir().join(format!("ozvyx-build-config-{}.ozvyx", std::process::id()));
        let file = fs::File::create(&project_path).unwrap();
        let mut archive = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("project.json", options).unwrap();
        archive
            .write_all(br#"{"name":"A&B Game","packageId":"com.test.game"}"#)
            .unwrap();
        archive.start_file("scene.json", options).unwrap();
        archive
            .write_all(br#"{"name":"A&B Game","package_id":"com.test.game","assets":[]}"#)
            .unwrap();
        archive.finish().unwrap();

        let config =
            BuildConfig::from_project(&project_path, None, None, None, None, None).unwrap();
        assert_eq!(config.app_name, "A&B Game");
        assert_eq!(config.package_id, "com.test.game");
        assert_eq!(config.version, "1.0.0");
        assert_eq!(config.version_code, 1_000_000);
        assert!(config.output.ends_with("com-test-game-debug.apk"));
        fs::remove_file(project_path).unwrap();
    }
}
