//! Conservative proof for the narrow record-only path set. Unknown commands and
//! source syntax are errors, so adding a new check cannot silently retain light.
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use develop_tools_core::{
    bun_version,
    develop_tools_manifest::{RustCi, RustCiJob, ci_declaration},
    rust_ci,
};
use serde_json::Value;

#[derive(Clone, Copy)]
enum ConfigPattern {
    Name(&'static str),
    NamePrefix(&'static str),
    NamePrefixSuffix(&'static str, &'static str),
    PathComponent(&'static str),
    CargoConfig,
}

impl ConfigPattern {
    fn matches(self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        match self {
            Self::Name(expected) => name == expected,
            Self::NamePrefix(prefix) => name.starts_with(prefix),
            Self::NamePrefixSuffix(prefix, suffix) => {
                name.starts_with(prefix) && name.ends_with(suffix)
            }
            Self::PathComponent(component) => path.split('/').any(|part| part == component),
            Self::CargoConfig => {
                let mut parts = path.rsplit('/');
                parts.next().is_some_and(|name| name.starts_with("config"))
                    && parts.next() == Some(".cargo")
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ConfigProof {
    Unsupported,
    PackageScripts,
}

// Runtime inputs are listed once. Package scripts (including pre/post lifecycle
// hooks) are traversed below; other formats need an adapter parser in 2.1.
const EXECUTION_CONFIGS: &[(ConfigPattern, ConfigProof)] = &[
    (ConfigPattern::NamePrefix(".env"), ConfigProof::Unsupported),
    (ConfigPattern::Name("bunfig.toml"), ConfigProof::Unsupported),
    (ConfigPattern::Name(".npmrc"), ConfigProof::Unsupported),
    (ConfigPattern::CargoConfig, ConfigProof::Unsupported),
    (
        ConfigPattern::NamePrefixSuffix("tsconfig", ".json"),
        ConfigProof::Unsupported,
    ),
    (
        ConfigPattern::PathComponent("node_modules"),
        ConfigProof::Unsupported,
    ),
    (
        ConfigPattern::Name("package.json"),
        ConfigProof::PackageScripts,
    ),
];

fn tracked(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut command = develop_tools_core::git(root);
    command.args(["ls-files", "-z", "--cached"]);
    let output = crate::process::output_retrying_text_file_busy(&mut command)
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "git ls-files failed; {}",
            develop_tools_core::process::ChildFailure::from_output(&output)
        ));
    }
    output
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8(s.to_vec()).map_err(|_| "non-UTF8 tracked path".into()))
        .collect()
}

struct Tree<'a> {
    root: &'a Path,
    files: BTreeSet<String>,
}

fn string_map(value: &yaml_serde::Value) -> bool {
    value.as_mapping().is_some_and(|map| {
        map.iter()
            .all(|(key, value)| key.as_str().is_some() && value.as_str().is_some())
    })
}

fn concurrency(value: &yaml_serde::Value) -> bool {
    value.as_mapping().is_some_and(|map| {
        map.iter().all(|(key, value)| match key.as_str() {
            Some("group") => value.as_str().is_some(),
            Some("cancel-in-progress") => value.as_bool().is_some() || value.as_str().is_some(),
            _ => false,
        })
    })
}

fn workflow_field(key: &str, value: &yaml_serde::Value) -> bool {
    match key {
        "name" | "run-name" => value.as_str().is_some(),
        "on" => {
            value.as_mapping().is_some()
                || value.as_sequence().is_some()
                || value.as_str().is_some()
        }
        "permissions" => string_map(value),
        "concurrency" => concurrency(value),
        "jobs" => value.as_mapping().is_some(),
        _ => false,
    }
}

fn manual_or_reusable_only(events: Option<&yaml_serde::Value>) -> bool {
    let allowed = |event: &yaml_serde::Value| {
        matches!(event.as_str(), Some("workflow_dispatch" | "workflow_call"))
    };
    match events {
        Some(yaml_serde::Value::Mapping(events)) => {
            !events.is_empty()
                && events.iter().all(|(event, options)| {
                    allowed(event) && (options.is_null() || options.is_mapping())
                })
        }
        Some(yaml_serde::Value::Sequence(events)) => {
            !events.is_empty() && events.iter().all(allowed)
        }
        Some(event) => allowed(event),
        None => false,
    }
}

fn static_reusable_workflow(reference: &str) -> bool {
    let component = |text: &str| {
        !text.is_empty()
            && !matches!(text, "." | "..")
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let workflow =
        |file: &str| component(file) && (file.ends_with(".yml") || file.ends_with(".yaml"));
    if let Some(file) = reference.strip_prefix("./.github/workflows/") {
        return workflow(file);
    }
    let Some((repo, target)) = reference.split_once("/.github/workflows/") else {
        return false;
    };
    repo.split_once('/')
        .is_some_and(|(owner, name)| component(owner) && component(name))
        && target
            .split_once('@')
            .is_some_and(|(file, git_ref)| workflow(file) && git_ref.split('/').all(component))
}

fn job_field(key: &str, value: &yaml_serde::Value) -> bool {
    match key {
        "name" | "if" => value.as_str().is_some(),
        "runs-on" => value.as_str() == Some("ubuntu-latest"),
        "needs" => {
            value.as_str().is_some()
                || value
                    .as_sequence()
                    .is_some_and(|items| items.iter().all(|item| item.as_str().is_some()))
        }
        "steps" => value.as_sequence().is_some(),
        "outputs" | "permissions" => string_map(value),
        "concurrency" => concurrency(value),
        "timeout-minutes" => value.as_u64().is_some(),
        _ => false,
    }
}

const BUN_ENV_TEMPLATE: &str = ".env.tpl";
// This release only auto-loads the documented dotenv names. Explicit loads
// still have to pass the command and source proof below.
const PROVEN_BUN_VERSION: &str = "1.5.0";
const BUN_CONFIG: &str = "bunfig.toml";
const GENERATED_CHECKOUT: &str = "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1";

fn generated_checkout_with(step: &yaml_serde::Value, value: &yaml_serde::Value) -> bool {
    step.get("uses").and_then(yaml_serde::Value::as_str) == Some(GENERATED_CHECKOUT)
        && step.as_mapping().is_some_and(|fields| fields.len() == 2)
        && value.as_mapping().is_some_and(|inputs| {
            inputs.len() == 1
                && inputs
                    .get("persist-credentials")
                    .and_then(yaml_serde::Value::as_bool)
                    == Some(false)
        })
}

fn prove_rust_steps(
    tree: &Tree<'_>,
    discovered: &mut BTreeSet<String>,
    name: &str,
    steps: &[yaml_serde::Value],
    rust: &RustCi,
    job: Option<&RustCiJob>,
) -> Result<(), String> {
    let mut generated = format!("      - uses: {GENERATED_CHECKOUT}\n        with:\n");
    if rust.fetch_history {
        generated.push_str("          fetch-depth: 0\n");
    }
    generated.push_str("          persist-credentials: false\n");
    rust_ci::push_steps(&mut generated, rust, job);
    let expected: Vec<yaml_serde::Value> =
        yaml_serde::from_str(&generated).map_err(|error| error.to_string())?;
    let mismatch = steps
        .iter()
        .zip(&expected)
        .position(|(actual, expected)| actual != expected)
        .or_else(|| (steps.len() != expected.len()).then(|| steps.len().min(expected.len())));
    if let Some(index) = mismatch {
        return Err(format!(
            "unresolved step setting: .github/workflows/ci-develop.yml:{name}:{index}"
        ));
    }

    for workspace in &rust.workspaces {
        prove_rust_inputs(tree, discovered, workspace, rust.test_runner == "nextest")?;
    }
    for (index, step) in steps.iter().enumerate() {
        let Some(run) = step.get("run").and_then(yaml_serde::Value::as_str) else {
            continue;
        };
        if let Some(dir) = step
            .get("working-directory")
            .and_then(yaml_serde::Value::as_str)
        {
            if !rust.workspaces.iter().any(|workspace| workspace == dir)
                || !matches!(
                    run,
                    rust_ci::RUSTUP_SHOW
                        | rust_ci::CARGO_FMT
                        | rust_ci::CARGO_CLIPPY
                        | rust_ci::CARGO_TEST
                        | rust_ci::CARGO_NEXTEST
                )
            {
                return Err(format!("unknown generated Rust command: {run}"));
            }
        } else {
            let root_build = rust.workspaces.iter().any(|dir| dir == ".")
                && run == "cargo build --locked --workspace --bins";
            let manifest_build = rust.workspaces.iter().any(|dir| {
                join(dir, "Cargo.toml").is_ok_and(|path| {
                    run == format!("cargo build --locked --manifest-path {path} --bins")
                })
            });
            if !root_build && !manifest_build {
                if run.contains('\n') {
                    return Err("unproven generated Rust toolchain verification script".into());
                }
                command(tree, discovered, run, ".", 0)?;
            }
        }
        discovered.insert(format!("{name}:{index}"));
    }
    Ok(())
}

fn prove_rust_inputs(
    tree: &Tree<'_>,
    discovered: &mut BTreeSet<String>,
    workspace: &str,
    nextest: bool,
) -> Result<(), String> {
    for name in ["Cargo.toml", "Cargo.lock"] {
        let path = join(workspace, name)?;
        tree.read(&path)?;
        discovered.insert(format!("cargo:{path}"));
    }
    let workspace_prefix = if workspace == "." {
        String::new()
    } else {
        format!("{workspace}/")
    };
    for path in tree
        .files
        .iter()
        .filter(|path| path.starts_with(&workspace_prefix) && path.ends_with("/Cargo.toml"))
    {
        tree.read(path)?;
        discovered.insert(format!("cargo:{path}"));
    }
    for parent in Path::new(workspace).ancestors() {
        let dir = if parent.as_os_str().is_empty() {
            "."
        } else {
            parent.to_str().ok_or("non-UTF8 Rust workspace")?
        };
        for name in [
            "rust-toolchain",
            "rust-toolchain.toml",
            "rustfmt.toml",
            ".rustfmt.toml",
        ] {
            let path = join(dir, name)?;
            let Some(contents) = rust_optional_input(tree, &path)? else {
                continue;
            };
            let fixed = if name == "rust-toolchain" {
                let channel = contents.trim();
                !channel.is_empty()
                    && channel
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            } else if name == "rust-toolchain.toml" {
                contents.parse::<toml::Table>().ok().is_some_and(|file| {
                    file.len() == 1
                        && file
                            .get("toolchain")
                            .and_then(toml::Value::as_table)
                            .is_some_and(|toolchain| {
                                toolchain
                                    .get("channel")
                                    .and_then(toml::Value::as_str)
                                    .is_some()
                                    && toolchain.iter().all(|(key, value)| match key.as_str() {
                                        "channel" | "profile" => value.is_str(),
                                        "components" | "targets" => {
                                            value.as_array().is_some_and(|values| {
                                                values.iter().all(toml::Value::is_str)
                                            })
                                        }
                                        _ => false,
                                    })
                            })
                })
            } else {
                false
            };
            if !fixed {
                return Err(format!("unresolved Rust configuration: {path}"));
            }
            discovered.insert(format!("config:{path}"));
        }
    }
    if nextest {
        let path = join(workspace, ".config/nextest.toml")?;
        if let Some(contents) = rust_optional_input(tree, &path)? {
            let config: toml::Table = contents
                .parse()
                .map_err(|_| format!("invalid nextest configuration: {path}"))?;
            if config.iter().any(|(key, value)| {
                key != "profile"
                    || !value.as_table().is_some_and(|profiles| {
                        profiles.values().all(|profile| {
                            profile.as_table().is_some_and(|profile| {
                                profile
                                    .iter()
                                    .all(|(key, value)| key == "fail-fast" && value.is_bool())
                            })
                        })
                    })
            }) {
                return Err(format!("unresolved nextest configuration: {path}"));
            }
            discovered.insert(format!("config:{path}"));
        }
    }
    Ok(())
}

fn rust_optional_input(tree: &Tree<'_>, path: &str) -> Result<Option<String>, String> {
    if tree.files.contains(path) {
        return tree.read(path).map(Some);
    }
    match tree.root.join(path).symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        _ => Err(format!("untracked or unsafe Rust configuration: {path}")),
    }
}

fn step_field(step: &yaml_serde::Value, key: &str, value: &yaml_serde::Value) -> bool {
    match key {
        "name" | "id" | "if" | "run" | "uses" | "working-directory" => value.as_str().is_some(),
        "continue-on-error" => value.as_bool() == Some(false),
        "with" => generated_checkout_with(step, value),
        _ => false,
    }
}

impl Tree<'_> {
    fn read(&self, path: &str) -> Result<String, String> {
        let relative = Path::new(path);
        if relative.is_absolute()
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            || !self.files.contains(path)
        {
            return Err(format!("untracked or unsafe path: {path}"));
        }
        let full = self.root.join(relative);
        if !full
            .symlink_metadata()
            .map_err(|e| e.to_string())?
            .is_file()
        {
            return Err(format!("non-regular file: {path}"));
        }
        let bytes = fs::read(&full).map_err(|e| e.to_string())?;
        let mut command = develop_tools_core::git(self.root);
        command.args(["show", &format!(":{path}")]);
        let index = crate::process::output_retrying_text_file_busy(&mut command)
            .map_err(|e| e.to_string())?;
        if !index.status.success() {
            return Err(format!(
                "index_read_failed: {path}; {}",
                develop_tools_core::process::ChildFailure::from_output(&index)
            ));
        }
        if index.stdout != bytes {
            return Err(format!("index mismatch: {path}"));
        }
        String::from_utf8(bytes).map_err(|_| format!("non-UTF8: {path}"))
    }
    fn read_version_input(&self, path: &str) -> Result<Option<String>, String> {
        if path == bun_version::MISE {
            match self.root.join(".config").symlink_metadata() {
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => return Err("non-directory Bun version configuration root".into()),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        match self.root.join(path).symlink_metadata() {
            Ok(metadata) if metadata.is_file() => {
                let text = self.read(path)?;
                if path == bun_version::MISE && !simple_mise_input(&text) {
                    return Err(format!("unproven legacy Bun version syntax: {path}"));
                }
                Ok(Some(text))
            }
            Ok(_) => Err(format!("non-regular Bun version input: {path}")),
            Err(error) if error.kind() == ErrorKind::NotFound && !self.files.contains(path) => {
                Ok(None)
            }
            Err(error) => Err(format!("{path}: {error}")),
        }
    }
}

// Keep the proof within the input subset shared by both shipped CI steps and
// the Rust resolver. Do not run arbitrary mise declarations in the proof.
fn simple_mise_input(text: &str) -> bool {
    let bare = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    text.lines().all(|line| {
        if !line
            .bytes()
            .all(|byte| byte == b'\t' || (b' '..=b'~').contains(&byte))
        {
            return false;
        }
        let line = line
            .split('#')
            .next()
            .unwrap_or_default()
            .trim_matches([' ', '\t']);
        line.is_empty()
            || line == "[tools]"
            || line.split_once('=').is_some_and(|(key, value)| {
                let key = key.trim_matches([' ', '\t']);
                let value = value.trim_matches([' ', '\t']);
                bare(key)
                    && !key.contains('.')
                    && ['"', '\''].into_iter().any(|quote| {
                        value
                            .strip_prefix(quote)
                            .and_then(|rest| rest.strip_suffix(quote))
                            .is_some_and(bare)
                    })
            })
    })
}

const PREVIOUS_BUN_RESOLVER: &str = include_str!("fixtures/previous-bun-version.txt");

fn prove_bun_setup(
    tree: &Tree<'_>,
    resolver: &yaml_serde::Value,
    setup: &yaml_serde::Value,
) -> Result<String, String> {
    let resolver_fields = resolver.as_mapping().map(|fields| fields.len());
    let run = resolver.get("run").and_then(yaml_serde::Value::as_str);
    let shell = resolver.get("shell").and_then(yaml_serde::Value::as_str);
    let previous = resolver_fields == Some(3) && run == Some(PREVIOUS_BUN_RESOLVER);
    let current = resolver_fields == Some(4)
        && shell == Some("bash")
        && run == Some(bun_version::fallback_command().as_str());
    let exact_resolver = (previous || current)
        && resolver.get("name").and_then(yaml_serde::Value::as_str) == Some(bun_version::STEP_NAME);
    let exact_setup = setup.as_mapping().is_some_and(|fields| fields.len() == 2)
        && setup.get("uses").and_then(yaml_serde::Value::as_str) == Some(bun_version::SETUP_ACTION)
        && setup
            .get("with")
            .and_then(yaml_serde::Value::as_mapping)
            .is_some_and(|inputs| {
                inputs.len() == 1
                    && inputs
                        .get("bun-version")
                        .and_then(yaml_serde::Value::as_str)
                        == Some(bun_version::SETUP_VERSION_INPUT)
            });
    if !exact_resolver || !exact_setup {
        return Err("unresolved generated Bun setup".into());
    }
    bun_version::resolve(|path| {
        tree.read_version_input(path)
            .map_err(|error| ("bun_version_input_unverified", error))
    })
    .map_err(|(code, detail)| format!("{code}: {detail}"))
}

fn workflow_entries(
    tree: &Tree<'_>,
    declaration: &Value,
    discovered: &mut BTreeSet<String>,
) -> Result<Vec<(String, String, String)>, String> {
    let workflows: Vec<_> = tree
        .files
        .iter()
        .filter(|p| {
            p.starts_with(".github/workflows/") && (p.ends_with(".yml") || p.ends_with(".yaml"))
        })
        .collect();
    if workflows.is_empty() {
        return Err("no workflows".into());
    }
    let mut entries = Vec::new();
    let mut standard_seen = false;
    let mut rust_jobs_seen = BTreeSet::new();
    let ci = declaration.get("ci").and_then(Value::as_object);
    let rust = if ci.is_some_and(|ci| ci.contains_key("rust")) {
        ci_declaration(declaration)?.and_then(|ci| ci.rust)
    } else {
        None
    };
    let mut standard_bun_version = None;
    for path in workflows {
        let value: yaml_serde::Value = yaml_serde::from_str(&tree.read(path)?)
            .map_err(|e| format!("invalid workflow {path}: {e}"))?;
        let fields = value.as_mapping().ok_or("non-mapping workflow")?;
        if fields
            .iter()
            .any(|(key, value)| !key.as_str().is_some_and(|key| workflow_field(key, value)))
        {
            return Err(format!("unresolved workflow setting: {path}"));
        }
        let jobs = value
            .get("jobs")
            .and_then(yaml_serde::Value::as_mapping)
            .ok_or_else(|| format!("no jobs: {path}"))?;
        if jobs.is_empty() {
            return Err(format!("empty jobs: {path}"));
        }
        if path.as_str() == ".github/workflows/ci-develop.yml" {
            standard_seen = true;
            let common_job = jobs.get("common").ok_or("missing common job")?;
            if common_job.get("if").is_some()
                || common_job.get("continue-on-error").is_some()
                || common_job.get("defaults").is_some()
                || common_job.get("env").is_some()
            {
                return Err("conditional or ignored common job".into());
            }
            let common = common_job
                .get("steps")
                .and_then(yaml_serde::Value::as_sequence)
                .ok_or("missing common job")?;
            if !common.iter().any(|step| {
                step.get("run")
                    .and_then(yaml_serde::Value::as_str)
                    .is_some_and(|run| {
                        matches!(
                            run.trim(),
                            "develop-docs-check --tracked"
                                | "tools/target/debug/develop-docs-check --tracked"
                        )
                    })
                    && step.get("continue-on-error").is_none()
                    && step.get("working-directory").is_none()
                    && step.get("env").is_none()
                    && step.get("shell").is_none()
                    && step.get("if").is_none_or(|condition| {
                        condition.as_str() == Some("github.event_name == 'push'")
                    })
            }) {
                return Err("light documentation check missing".into());
            }
            if jobs.get("scope").is_none() {
                return Err("scope job missing".into());
            }
        }
        for (name, job) in jobs {
            let name = name.as_str().ok_or("non-string job")?;
            let fields = job.as_mapping().ok_or("non-mapping job")?;
            if let Some(target) = job.get("uses") {
                // An in-repository push caller would also have a job-level uses
                // and must independently pass the same event check.
                if path.as_str() == ".github/workflows/ci-develop.yml"
                    || !manual_or_reusable_only(value.get("on"))
                    || fields.len() != 1
                    || !target.as_str().is_some_and(static_reusable_workflow)
                {
                    return Err(format!("unproven reusable job: {path}:{name}"));
                }
                discovered.insert(format!("reusable-non-push:{path}:{name}"));
                continue;
            }
            if fields
                .iter()
                .any(|(key, value)| !key.as_str().is_some_and(|key| job_field(key, value)))
            {
                return Err(format!("unresolved job setting: {path}:{name}"));
            }
            if path.as_str() == ".github/workflows/ci-develop.yml"
                && matches!(name, "common" | "scope")
            {
                continue;
            }
            let steps = job
                .get("steps")
                .and_then(yaml_serde::Value::as_sequence)
                .ok_or_else(|| format!("unknown job: {path}:{name}"))?;
            if path.as_str() == ".github/workflows/ci-develop.yml"
                && let Some(rust) = &rust
            {
                let declared_job = rust.jobs.as_ref().and_then(|jobs| {
                    let suffix = name.strip_prefix("rust-")?;
                    jobs.iter().find(|job| job.name == suffix)
                });
                if (name == "rust" && rust.jobs.is_none()) || declared_job.is_some() {
                    prove_rust_steps(tree, discovered, name, steps, rust, declared_job)?;
                    rust_jobs_seen.insert(name.to_owned());
                    continue;
                }
            }
            let mut indexed_steps = steps.iter().enumerate();
            while let Some((index, step)) = indexed_steps.next() {
                if path.as_str() == ".github/workflows/ci-develop.yml"
                    && name == "bun"
                    && step.get("id").and_then(yaml_serde::Value::as_str)
                        == Some(bun_version::STEP_ID)
                {
                    if index != 1
                        || !steps[0]
                            .get("with")
                            .is_some_and(|with| generated_checkout_with(&steps[0], with))
                    {
                        return Err("generated Bun setup must follow checkout".into());
                    }
                    let (setup_index, setup) =
                        indexed_steps.next().ok_or("missing Bun setup action")?;
                    standard_bun_version = Some(prove_bun_setup(tree, step, setup)?);
                    discovered.extend([format!("{name}:{index}"), format!("{name}:{setup_index}")]);
                    continue;
                }
                let fields = step.as_mapping().ok_or("non-mapping step")?;
                if fields.iter().any(|(key, value)| {
                    !key.as_str().is_some_and(|key| step_field(step, key, value))
                }) {
                    return Err(format!("unresolved step setting: {path}:{name}:{index}"));
                }
                if let Some(run) = step.get("run") {
                    let run = run.as_str().ok_or("non-string run")?;
                    let dir = match step.get("working-directory") {
                        Some(value) => value.as_str().ok_or("non-string working-directory")?,
                        None => ".",
                    };
                    let id = if path.as_str() == ".github/workflows/ci-develop.yml" {
                        format!("{name}:{index}")
                    } else {
                        format!("{path}:{name}:{index}")
                    };
                    entries.push((id, run.to_owned(), dir.trim_matches('\'').to_owned()));
                } else if let Some(action) = step.get("uses").and_then(yaml_serde::Value::as_str) {
                    if action.starts_with("actions/checkout@")
                        && !step
                            .get("with")
                            .is_some_and(|value| generated_checkout_with(step, value))
                    {
                        return Err(format!("unresolved checkout step: {path}:{name}:{index}"));
                    }
                    if action != GENERATED_CHECKOUT {
                        return Err(format!("unknown action: {action}"));
                    }
                } else {
                    return Err(format!("unknown step: {path}:{name}:{index}"));
                }
            }
        }
    }
    if let Some(rust) = &rust {
        let required = rust.jobs.as_ref().map_or(1, Vec::len);
        if rust_jobs_seen.len() != required {
            return Err("declared Rust job missing".into());
        }
    }
    if !standard_seen || (entries.is_empty() && rust_jobs_seen.is_empty()) {
        return Err("standard CI or heavy entries missing".into());
    }
    let proven_bun = standard_bun_version.as_deref() == Some(PROVEN_BUN_VERSION)
        && !entries.iter().any(|(id, run, _)| {
            !id.starts_with("bun:")
                && run
                    .trim()
                    .trim_matches('\'')
                    .split_ascii_whitespace()
                    .next()
                    == Some("bun")
        });
    if tree.files.contains(BUN_ENV_TEMPLATE) {
        if !proven_bun {
            return Err(format!("unproven Bun dotenv template: {BUN_ENV_TEMPLATE}"));
        }
        tree.read(BUN_ENV_TEMPLATE)?;
    }
    if tree.files.contains(BUN_CONFIG) {
        if !proven_bun {
            return Err(format!("unproven Bun version for {BUN_CONFIG}"));
        }
        prove_bun_config(tree, discovered)?;
    }
    Ok(entries)
}

fn prove_bun_config(tree: &Tree<'_>, discovered: &mut BTreeSet<String>) -> Result<(), String> {
    let config: toml::Table = tree
        .read(BUN_CONFIG)?
        .parse()
        .map_err(|e| format!("invalid {BUN_CONFIG}: {e}"))?;
    for (key, value) in &config {
        let table = value
            .as_table()
            .ok_or_else(|| format!("non-table Bun configuration: {key}"))?;
        match key.as_str() {
            "install" => {
                // The command proof does not allow running an install or loading a scanner.
                let valid = table.iter().all(|(name, value)| match name.as_str() {
                    "linker" => value.as_str() == Some("isolated"),
                    "lockfile" => value.as_table().is_some_and(|lockfile| {
                        lockfile.len() == 1
                            && lockfile.get("save").and_then(toml::Value::as_bool) == Some(true)
                    }),
                    "security" => value.as_table().is_some_and(|security| {
                        security.len() == 1
                            && security.get("scanner").and_then(toml::Value::as_str)
                                == Some("@socketsecurity/bun-security-scanner")
                    }),
                    _ => false,
                });
                if !valid {
                    return Err("unresolved Bun install configuration".into());
                }
            }
            "test" => {
                if table
                    .keys()
                    .any(|key| !matches!(key.as_str(), "preload" | "pathIgnorePatterns"))
                    || table.get("pathIgnorePatterns").is_some_and(|patterns| {
                        !patterns.as_array().is_some_and(|patterns| {
                            patterns
                                .iter()
                                .map(toml::Value::as_str)
                                .eq([Some("docs/reviews"), Some("docs/reviews/**")])
                        })
                    })
                {
                    return Err("unresolved Bun test configuration".into());
                }
                let preload = table
                    .get("preload")
                    .and_then(toml::Value::as_array)
                    .ok_or("unresolved Bun test configuration")?;
                for value in preload {
                    let path = value
                        .as_str()
                        .filter(|path| static_module_path(path))
                        .ok_or("unresolved Bun test preload")?;
                    let path = join(".", path)?;
                    source(tree, discovered, &path, 0)?;
                }
            }
            _ => return Err(format!("unresolved Bun configuration: {key}")),
        }
    }
    discovered.insert(format!("config:{BUN_CONFIG}"));
    Ok(())
}

fn join(dir: &str, path: &str) -> Result<String, String> {
    let full = if dir == "." {
        PathBuf::from(path)
    } else {
        Path::new(dir).join(path)
    };
    if full
        .components()
        .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!("dynamic or unsafe path: {}", full.display()));
    }
    Ok(full
        .components()
        .filter_map(|part| match part {
            Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/"))
}

fn command(
    tree: &Tree<'_>,
    entries: &mut BTreeSet<String>,
    run: &str,
    dir: &str,
    depth: usize,
) -> Result<(), String> {
    if depth > 16 {
        return Err("recursive script".into());
    }
    let run = run.trim().trim_matches('\'');
    if run.contains([
        '\n', ';', '|', '$', '`', '*', '?', '{', '}', '<', '>', '&', '\\',
    ]) {
        return Err(format!("dynamic shell: {run}"));
    }
    let words: Vec<_> = run.split_ascii_whitespace().collect();
    match words.as_slice() {
        ["echo", ..] | ["rustup", "show"] => Ok(()),
        ["bun", "run", name] => {
            let package_path = join(dir, "package.json")?;
            let package: Value =
                serde_json::from_str(&tree.read(&package_path)?).map_err(|e| e.to_string())?;
            let script = package
                .get("scripts")
                .and_then(|v| v.get(*name))
                .and_then(Value::as_str)
                .ok_or_else(|| format!("unknown package script: {name}"))?;
            entries.insert(format!("package:{package_path}:{name}"));
            command(tree, entries, script, dir, depth + 1)
        }
        ["bun", path] if path.ends_with(".ts") || path.ends_with(".js") => {
            let path = join(dir, path)?;
            source(tree, entries, &path, 0)
        }
        _ => Err(format!("unknown command: {run}")),
    }
}

fn static_module_path(path: &str) -> bool {
    path.starts_with("./")
        && (path.ends_with(".ts") || path.ends_with(".js"))
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/_.-".contains(&byte))
}

fn source(
    tree: &Tree<'_>,
    entries: &mut BTreeSet<String>,
    path: &str,
    depth: usize,
) -> Result<(), String> {
    if depth > 16 {
        return Err(format!("recursive source import or depth limit: {path}"));
    }
    if path.ends_with(".rs") {
        return Err(format!("Rust source requires an adapter parser: {path}"));
    }
    let entry = format!("source:{path}");
    if entries.contains(&entry) {
        return Ok(());
    }
    let source_text = tree.read(path)?;
    if source_text.trim().is_empty() {
        return Err(format!("empty source: {path}"));
    }
    // This first supported source subset is deliberately tiny. Anything outside
    // it needs an adapter extension with a parser before it can be proven safe.
    for statement in source_text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let import = statement.strip_prefix("import ").and_then(|value| {
            value
                .strip_prefix('\'')
                .and_then(|value| value.strip_suffix("';"))
                .or_else(|| {
                    value
                        .strip_prefix('"')
                        .and_then(|value| value.strip_suffix("\";"))
                })
        });
        if let Some(import) = import.filter(|path| static_module_path(path)) {
            let dir = path.rsplit_once('/').map_or(".", |(dir, _)| dir);
            let import = join(dir, import)?;
            self::source(tree, entries, &import, depth + 1)?;
            continue;
        }
        if !statement
            .strip_prefix("console.log('")
            .and_then(|rest| rest.strip_suffix("');"))
            .is_some_and(|content| {
                content
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == ' ')
            })
        {
            return Err(format!("unresolved source read or syntax: {path}"));
        }
    }
    entries.insert(entry);
    Ok(())
}

/// The supplied adapter set is only coverage evidence; the checker discovers
/// entries from tracked workflows and traverses their commands itself.
pub fn check(root: &Path, covered: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
    let tree = Tree {
        root,
        files: tracked(root)?,
    };
    for path in &tree.files {
        if path != BUN_ENV_TEMPLATE
            && path != BUN_CONFIG
            && EXECUTION_CONFIGS.iter().any(|(pattern, proof)| {
                pattern.matches(path) && matches!(proof, ConfigProof::Unsupported)
            })
        {
            return Err(format!("unresolved execution configuration: {path}"));
        }
    }
    let manifest = develop_tools_core::develop_tools_manifest::locate_in(|path| {
        Ok(tree.files.contains(path))
    })?
    .ok_or("missing CI declaration")?;
    let declaration: Value = serde_json::from_str(&tree.read(manifest)?)
        .map_err(|e| format!("invalid CI declaration: {e}"))?;
    let ci = declaration
        .get("ci")
        .and_then(Value::as_object)
        .ok_or("missing CI declaration")?;
    if ci.get("recordOnlySkip") != Some(&Value::Bool(true)) {
        return Err("record-only skip is not enabled".into());
    }
    if ci.get("bun").is_some_and(|value| !value.is_object())
        || ci.get("rust").is_some_and(|value| !value.is_object())
    {
        return Err("invalid CI check declaration".into());
    }
    let mut discovered = BTreeSet::new();
    let mut bun_check = false;
    for (id, run, dir) in workflow_entries(&tree, &declaration, &mut discovered)? {
        if id.starts_with("bun:")
            && run.trim().trim_matches('\'').starts_with("bun run ")
            && !run.contains("ci:install")
        {
            bun_check = true;
        }
        discovered.insert(id);
        command(&tree, &mut discovered, &run, &dir, 0)?;
    }
    if ci.contains_key("bun") && !bun_check {
        return Err("declared Bun check missing".into());
    }
    for package in tree.files.iter().filter(|path| {
        EXECUTION_CONFIGS.iter().any(|(pattern, proof)| {
            pattern.matches(path) && matches!(proof, ConfigProof::PackageScripts)
        })
    }) {
        let value: Value = serde_json::from_str(&tree.read(package)?).map_err(|e| e.to_string())?;
        let fields = value.as_object().ok_or("non-object package.json")?;
        if fields.iter().any(|(key, value)| match key.as_str() {
            "name" | "version" | "type" => !value.is_string(),
            "private" => !value.is_boolean(),
            "scripts" => !value
                .as_object()
                .is_some_and(|scripts| scripts.values().all(Value::is_string)),
            _ => true,
        }) {
            return Err(format!("unresolved package configuration: {package}"));
        }
        if let Some(scripts) = value.get("scripts").and_then(Value::as_object) {
            let dir = package
                .strip_suffix("package.json")
                .unwrap_or("")
                .trim_end_matches('/');
            let dir = if dir.is_empty() { "." } else { dir };
            for (name, script) in scripts {
                discovered.insert(format!("package:{package}:{name}"));
                command(
                    &tree,
                    &mut discovered,
                    script.as_str().ok_or("non-string package script")?,
                    dir,
                    0,
                )?;
            }
        }
    }
    for cargo in tree
        .files
        .iter()
        .filter(|path| path.as_str() == "Cargo.toml" || path.ends_with("/Cargo.toml"))
    {
        let value: toml::Table = tree
            .read(cargo)?
            .parse()
            .map_err(|e| format!("invalid Cargo manifest: {e}"))?;
        if value.get("package").is_some() {
            if value.get("lib").is_some()
                || value.get("bin").is_some()
                || value.get("test").is_some()
                || value.get("example").is_some()
                || value.get("bench").is_some()
                || value
                    .get("package")
                    .and_then(toml::Value::as_table)
                    .is_some_and(|package| package.contains_key("build"))
            {
                return Err(format!("explicit Cargo target requires parser: {cargo}"));
            }
            let dir = cargo.strip_suffix("Cargo.toml").unwrap_or("");
            let target_paths = ["src/lib.rs", "src/main.rs", "build.rs"];
            for path in target_paths {
                let full = format!("{dir}{path}");
                if tree.files.contains(&full) {
                    discovered.insert(format!("rust:{full}"));
                    source(&tree, &mut discovered, &full, 0)?;
                }
            }
            for path in tree.files.iter().filter(|path| {
                path.starts_with(&format!("{dir}src/bin/"))
                    || path.starts_with(&format!("{dir}tests/"))
            }) {
                if path.ends_with(".rs") {
                    discovered.insert(format!("rust:{path}"));
                    source(&tree, &mut discovered, path, 0)?;
                }
            }
            if tree.files.iter().any(|path| {
                (path.starts_with(&format!("{dir}examples/"))
                    || path.starts_with(&format!("{dir}benches/")))
                    && path.ends_with(".rs")
            }) {
                return Err(format!("Cargo example or bench requires parser: {cargo}"));
            }
        }
    }
    for path in tree.files.iter().filter(|path| {
        ConfigPattern::NamePrefix("rust-toolchain").matches(path)
            || ConfigPattern::Name("nextest.toml").matches(path)
            || ConfigPattern::Name("rustfmt.toml").matches(path)
            || ConfigPattern::Name(".rustfmt.toml").matches(path)
    }) {
        if !discovered.contains(&format!("config:{path}")) {
            return Err(format!("unresolved execution configuration: {path}"));
        }
    }
    if &discovered != covered {
        return Err(format!(
            "adapter coverage mismatch: discovered={discovered:?}"
        ));
    }
    Ok(discovered)
}
