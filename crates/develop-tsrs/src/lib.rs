//! Validates the repo-local tsrs pin before the native compiler is started.

pub use develop_tools_core::cli_help::Help;
use island_secrets::declaration::strip_jsonc;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const PIN: &str = include_str!("../tsrs-pin.json");
const LAUNCHER: &str = "tsrs";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Pin {
    registry: String,
    version: String,
    launcher_integrity: String,
    platforms: BTreeMap<String, String>,
}

fn load_json(path: &Path, jsonc: bool) -> Result<Value, String> {
    let source = fs::read_to_string(path)
        .map_err(|error| format!("tsrs_input_unreadable: {}: {error}", path.display()))?;
    let source = if jsonc {
        strip_jsonc(&source)
            .map_err(|error| format!("tsrs_input_invalid: {}: {error}", path.display()))?
    } else {
        source
    };
    serde_json::from_str(&source)
        .map_err(|error| format!("tsrs_input_invalid: {}: {error}", path.display()))
}

fn related_package(selector: &str) -> bool {
    selector
        .split('>')
        .map(str::trim)
        .any(|name| name == LAUNCHER || name.starts_with("tsrs@") || name.starts_with("@tsrs/"))
}

fn reject_overrides(value: &Value) -> Result<(), String> {
    for field in ["patchedDependencies", "overrides", "resolutions"] {
        if let Some(entries) = value.get(field).and_then(Value::as_object)
            && entries.keys().any(|name| related_package(name))
        {
            return Err(format!("tsrs_dependency_override: {field}"));
        }
    }
    Ok(())
}

fn locked_package<'a>(
    packages: &'a Value,
    pin: &Pin,
    name: &str,
    integrity: &str,
) -> Result<&'a Value, String> {
    let Some(entry) = packages[name].as_array().filter(|entry| entry.len() == 4) else {
        return Err(format!("tsrs_lock_package_missing: {name}"));
    };
    let package_version = format!("{name}@{}", pin.version);
    if entry[0].as_str() != Some(package_version.as_str()) {
        return Err(format!("tsrs_lock_version_mismatch: {name}"));
    }
    let leaf = name.rsplit('/').next().unwrap_or(name);
    let registry_url = format!("{}/{name}/-/{leaf}-{}.tgz", pin.registry, pin.version);
    let registry = entry[1].as_str();
    if registry != Some("") && registry != Some(registry_url.as_str()) {
        return Err(format!("tsrs_lock_registry_mismatch: {name}"));
    }
    if entry[3].as_str() != Some(integrity) {
        return Err(format!("tsrs_lock_integrity_mismatch: {name}"));
    }
    Ok(&entry[2])
}

fn validate_lock(repo: &Path, pin: &Pin) -> Result<(), String> {
    let manifest = load_json(&repo.join("package.json"), false)?;
    let lock = load_json(&repo.join("bun.lock"), true)?;
    reject_overrides(&manifest)?;
    reject_overrides(&lock)?;
    if lock["lockfileVersion"].as_u64() != Some(2) {
        return Err("tsrs_lock_format_unsupported: bun.lock v2 is required".to_owned());
    }
    for (source, package) in [
        ("package.json", &manifest),
        ("bun.lock workspaces root", &lock["workspaces"][""]),
    ] {
        if package["devDependencies"][LAUNCHER].as_str() != Some(pin.version.as_str())
            || !package["dependencies"][LAUNCHER].is_null()
            || !package["optionalDependencies"][LAUNCHER].is_null()
        {
            return Err(format!("tsrs_exact_dev_dependency_required: {source}"));
        }
    }
    let packages = &lock["packages"];
    let launcher = locked_package(packages, pin, LAUNCHER, &pin.launcher_integrity)?;
    for (platform, integrity) in &pin.platforms {
        let native = format!("@tsrs/{platform}");
        if launcher["optionalDependencies"][&native].as_str() != Some(pin.version.as_str()) {
            return Err(format!("tsrs_native_pin_missing: {native}"));
        }
        locked_package(packages, pin, &native, integrity)?;
    }
    Ok(())
}

fn platform() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") if cfg!(target_env = "gnu") => Ok("linux-x64-gnu"),
        ("macos", "aarch64") => Ok("darwin-arm64"),
        ("macos", "x86_64") => Ok("darwin-x64"),
        (os, arch) => Err(format!("tsrs_platform_unsupported: {os}/{arch}")),
    }
}

fn resolve_in(root: &Path, candidate: &Path) -> Result<PathBuf, String> {
    let resolved = candidate
        .canonicalize()
        .map_err(|error| format!("tsrs_install_missing: {}: {error}", candidate.display()))?;
    if !resolved.starts_with(root) {
        return Err(format!(
            "tsrs_install_outside_repo: {}",
            candidate.display()
        ));
    }
    Ok(resolved)
}

fn installed_package(
    install_root: &Path,
    candidate: &Path,
    name: &str,
    version: &str,
) -> Result<PathBuf, String> {
    let directory = resolve_in(install_root, candidate)?;
    let package = load_json(&directory.join("package.json"), false)?;
    if package["name"].as_str() != Some(name) || package["version"].as_str() != Some(version) {
        return Err(format!("tsrs_installed_version_mismatch: {name}"));
    }
    Ok(directory)
}

fn check_install(
    repo: &Path,
    pin: &Pin,
    platform: &str,
    mut environment: impl Iterator<Item = std::ffi::OsString>,
) -> Result<String, String> {
    if environment.any(|name| name.to_string_lossy().starts_with("TSRS_")) {
        return Err("tsrs_environment_override: unset TSRS_* before running check-tsrs".to_owned());
    }
    if !pin.platforms.contains_key(platform) {
        return Err(format!("tsrs_platform_unpinned: {platform}"));
    }
    validate_lock(repo, pin)?;
    let checkout = repo
        .canonicalize()
        .map_err(|error| format!("tsrs_repo_unreadable: {}: {error}", repo.display()))?;
    let modules = resolve_in(&checkout, &checkout.join("node_modules"))?;
    let launcher = installed_package(&modules, &modules.join(LAUNCHER), LAUNCHER, &pin.version)?;
    let native = format!("@tsrs/{platform}");
    // Bun's isolated linker places the native dependency next to the launcher in its store.
    // In a hoisted install the same lookup resolves under the top-level node_modules.
    let dependency_root = launcher.parent().ok_or("tsrs_launcher_root_missing")?;
    let package = installed_package(
        &modules,
        &dependency_root.join(&native),
        &native,
        &pin.version,
    )?;
    let executable = package.join(LAUNCHER);
    if !executable
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file())
    {
        return Err(format!(
            "tsrs_native_executable_missing: {}",
            executable.display()
        ));
    }
    let output = std::process::Command::new(&executable)
        .current_dir(checkout)
        .arg("--version")
        .output()
        .map_err(|error| format!("tsrs_native_start_failed: {error}"))?;
    if !output.status.success() {
        let failure = develop_tools_core::process::ChildFailure::from_output(&output);
        return Err(format!("tsrs_native_failed; {failure}"));
    }
    let banner = std::str::from_utf8(&output.stdout)
        .map_err(|_| "tsrs_native_version_unreadable")?
        .trim_end();
    let reported = banner
        .strip_prefix("Version ")
        .and_then(|line| line.split_once(" (tsrs "))
        .and_then(|(_, suffix)| suffix.split_once(','))
        .map(|(version, _)| version);
    if reported != Some(pin.version.as_str()) {
        return Err(format!(
            "tsrs_native_version_mismatch: expected {}",
            pin.version
        ));
    }
    Ok(banner.to_owned())
}

fn run(help: Help<'_>) -> Result<String, String> {
    let mut args = std::env::args_os().skip(1);
    let repo = args
        .next()
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    if repo == Path::new("--help") || repo == Path::new("-h") {
        return Ok(help.render().trim_end().to_owned());
    }
    if args.next().is_some() || repo.as_os_str().to_string_lossy().starts_with('-') {
        return Err("usage: check-tsrs [repo-install-root]".to_owned());
    }
    let pin =
        serde_json::from_str(PIN).map_err(|error| format!("tsrs_build_pin_invalid: {error}"))?;
    check_install(
        &repo,
        &pin,
        platform()?,
        std::env::vars_os().map(|(name, _)| name),
    )
}

/// Run the check-tsrs command, shared by both Cargo entry points.
pub fn check_tsrs_main(help: Help<'_>) {
    match run(help) {
        Ok(banner) => println!("{banner}"),
        Err(error) => {
            eprintln!("check-tsrs: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;

    const VERSION: &str = "7.1.0-beta.tsrs6";
    const LAUNCHER_SRI: &str = "sha512-In0vDGTLuIoGkW+yN8cwvyxJq04TEgrPJqA5I4l8Y4RBzDuORr1own/9Dj6jfXQRnKYixvZJN0ylUgSbY905bA==";
    const NATIVE: &str = "@tsrs/linux-x64-gnu";
    const NATIVE_SRI: &str = "sha512-iwhGrdOxdiBSmrgzkndVSkaMj1hNMe4xaOjVPBiWEJe5f34ZwB8fmjqaoNLphCy6oJKYmXgbVGDtiyfoSBKzRQ==";

    fn fixture() -> (tempfile::TempDir, Pin, Value) {
        let repo = tempfile::tempdir().unwrap();
        let pin = json!({
            "registry": "https://registry.npmjs.org",
            "version": VERSION,
            "launcherIntegrity": LAUNCHER_SRI,
            "platforms": {"linux-x64-gnu": NATIVE_SRI}
        });
        let lock = json!({
            "lockfileVersion": 2,
            "workspaces": {"": {"devDependencies": {"tsrs": VERSION}}},
            "packages": {
                "tsrs": [format!("tsrs@{VERSION}"), "", {"optionalDependencies": {NATIVE: VERSION}}, LAUNCHER_SRI],
                NATIVE: [format!("{NATIVE}@{VERSION}"), "", {"os": "linux", "cpu": "x64", "libc": "glibc"}, NATIVE_SRI]
            }
        });
        set_manifest(repo.path(), VERSION);
        set_lock(repo.path(), &lock);
        (repo, serde_json::from_value(pin).unwrap(), lock)
    }

    fn set_manifest(root: &Path, declaration: &str) {
        fs::write(
            root.join("package.json"),
            json!({"devDependencies": {"tsrs": declaration}}).to_string(),
        )
        .unwrap();
    }

    fn set_lock(root: &Path, lock: &Value) {
        fs::write(root.join("bun.lock"), lock.to_string()).unwrap();
    }

    #[test]
    fn accepts_a_matching_package_manifest_and_bun_lock() {
        let (repo, pin, _) = fixture();
        assert_eq!(validate_lock(repo.path(), &pin), Ok(()));
    }

    #[test]
    fn rejects_ranges_even_when_the_locked_version_is_exact() {
        let (repo, pin, _) = fixture();
        set_manifest(repo.path(), &format!("^{VERSION}"));

        let error = validate_lock(repo.path(), &pin).unwrap_err();
        assert!(error.starts_with("tsrs_exact_dev_dependency_required"));
    }

    #[test]
    fn rejects_a_modified_native_integrity() {
        let (repo, pin, mut lock) = fixture();
        lock["packages"][NATIVE][3] = json!(LAUNCHER_SRI);
        set_lock(repo.path(), &lock);

        let error = validate_lock(repo.path(), &pin).unwrap_err();
        assert!(error.starts_with("tsrs_lock_integrity_mismatch"));
    }

    #[test]
    fn rejects_native_patches_even_with_a_matching_base_integrity() {
        let (repo, pin, mut lock) = fixture();
        lock["patchedDependencies"] = json!({format!("{NATIVE}@{VERSION}"): "native.patch"});
        set_lock(repo.path(), &lock);

        let error = validate_lock(repo.path(), &pin).unwrap_err();
        assert!(error.starts_with("tsrs_dependency_override"));
    }

    fn initialize_installed_package(root: &Path, name: &str) -> PathBuf {
        let package = root.join("node_modules").join(name);
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("package.json"),
            json!({"name": name, "version": VERSION}).to_string(),
        )
        .unwrap();
        package
    }

    #[cfg(unix)]
    #[test]
    fn starts_the_repo_local_native_compiler() {
        use std::os::unix::fs::PermissionsExt;

        let (repo, pin, _) = fixture();
        initialize_installed_package(repo.path(), LAUNCHER);
        let executable = initialize_installed_package(repo.path(), NATIVE).join(LAUNCHER);
        let expected = format!("Version 7.1.0-beta (tsrs {VERSION}, microsoft/TypeScript@fixture)");
        fs::write(
            &executable,
            format!("#!/bin/sh\n[ \"$1\" = --version ] || exit 2\nprintf '%s\\n' '{expected}'\n"),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(
            check_install(repo.path(), &pin, "linux-x64-gnu", std::iter::empty()),
            Ok(expected)
        );
    }

    #[cfg(unix)]
    #[test]
    fn preserves_native_failure_reason_and_exit() {
        use std::os::unix::fs::PermissionsExt;

        let (repo, pin, _) = fixture();
        initialize_installed_package(repo.path(), LAUNCHER);
        let executable = initialize_installed_package(repo.path(), NATIVE).join(LAUNCHER);
        fs::write(
            &executable,
            "#!/bin/sh\nprintf 'compiler_unavailable\\n' >&2\nexit 37\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();

        let error =
            check_install(repo.path(), &pin, "linux-x64-gnu", std::iter::empty()).unwrap_err();
        assert_eq!(error, "tsrs_native_failed; compiler_unavailable / exit=37");
    }

    #[test]
    fn fails_if_the_native_package_is_missing_after_install() {
        let (repo, pin, _) = fixture();
        initialize_installed_package(repo.path(), LAUNCHER);

        let error =
            check_install(repo.path(), &pin, "linux-x64-gnu", std::iter::empty()).unwrap_err();
        assert!(error.starts_with("tsrs_install_missing"));
        assert!(error.contains(NATIVE));
    }

    #[test]
    fn refuses_env_overrides_before_starting_the_compiler() {
        let (repo, pin, _) = fixture();
        for name in ["TSRS_BINARY", "TSRS_FAST"] {
            let error = check_install(
                repo.path(),
                &pin,
                "linux-x64-gnu",
                [name.into()].into_iter(),
            )
            .unwrap_err();
            assert!(error.starts_with("tsrs_environment_override"));
        }
    }
}
