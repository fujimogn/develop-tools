//! Shared Rust CI step renderer for the generator and the published dependency checker.

use std::fmt::Write;

use crate::develop_tools_manifest::{RustCheck, RustCi, RustCiJob};

pub const RUSTUP_SHOW: &str = "rustup show";
pub const CARGO_FMT: &str = "cargo fmt --all --check";
pub const CARGO_CLIPPY: &str = "cargo clippy --workspace --all-targets --locked -- -D warnings";
pub const CARGO_TEST: &str = "cargo test --workspace --locked --lib --bins";
pub const CARGO_NEXTEST: &str = "cargo nextest run --workspace --locked --lib --bins";

pub const RUST_CACHE: &str =
    "Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3";
pub const NEXTEST_INSTALL: &str =
    "taiki-e/install-action@6b1983e84476c97f6b18dcdbcd440e2c7b9cb579 # v2.91.0";
const NEXTEST_VERSION: &str = "0.9.152";
const TOOLCHAIN_CACHE: &str = "55cc8345863c7cc4c66a329aec7e433d2d1c52a9 # v6.1.0";

/// Update SHA-pinned nextest installer steps without changing any other bytes.
pub fn with_current_nextest_install(workflow: &str) -> String {
    const STEP: &str = "      - uses: ";
    const ACTION: &str = "taiki-e/install-action@";
    let mut updated = String::with_capacity(workflow.len());
    for line in workflow.split_inclusive('\n') {
        let pin = line
            .strip_prefix(STEP)
            .and_then(|line| line.strip_prefix(ACTION));
        if pin
            .and_then(|pin| pin.strip_suffix('\n'))
            .and_then(|pin| pin.split_once(" # v"))
            .is_some_and(|(sha, tag)| {
                let mut version = tag.split('.');
                sha.len() == 40
                    && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && (&mut version)
                        .take(3)
                        .filter(|field| {
                            !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit())
                        })
                        .count()
                        == 3
                    && version.next().is_none()
            })
        {
            let _ = writeln!(updated, "{STEP}{NEXTEST_INSTALL}");
        } else {
            updated.push_str(line);
        }
    }
    updated
}

/// Environment shared by the Cargo launchers for an opted-in repository.
pub const GENERIC_CARGO_CPU_ENV: &str = "unset RUSTFLAGS\nexport CARGO_ENCODED_RUSTFLAGS=''";

/// Start subsequent Bash steps with the fixed Cargo environment, including repo extra steps.
pub fn push_generic_cpu_step(out: &mut String) {
    out.push_str("      - name: Set generic Cargo CPU\n        shell: bash\n        run: |\n");
    out.push_str("          cargo_cpu_env=\"$RUNNER_TEMP/develop-cargo-cpu.env\"\n");
    out.push_str("          cat > \"$cargo_cpu_env\" <<'CARGO_CPU_ENV'\n");
    for line in GENERIC_CARGO_CPU_ENV.lines() {
        out.push_str("          ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(
        "          CARGO_CPU_ENV\n          printf 'BASH_ENV=%s\\n' \"$cargo_cpu_env\" >> \"$GITHUB_ENV\"\n          printf '%s\\n' 'cpu=generic' >&2\n",
    );
}

/// Render the Rust-specific steps after checkout and any Bun setup.
pub fn push_steps(out: &mut String, rust: &RustCi, job: Option<&RustCiJob>) {
    if rust.runner_disk_headroom {
        out.push_str(
            "      - name: Check Rust runner disk headroom\n        run: ./bin/ci-rust-disk-headroom\n",
        );
    }
    let shared_key = job.map_or_else(
        || "ci-develop".to_owned(),
        |job| format!("ci-develop-{}", job.name),
    );
    if rust.test_runner == "nextest" {
        let _ = write!(
            out,
            "      - uses: {NEXTEST_INSTALL}\n        with:\n          tool: cargo-nextest@{NEXTEST_VERSION}\n          checksum: true\n          fallback: none\n"
        );
    }
    let toolchain_key = if rust.cache_toolchain {
        let files: Vec<String> = rust
            .workspaces
            .iter()
            .map(|workspace| {
                if workspace == "." {
                    "rust-toolchain.toml".to_owned()
                } else {
                    format!("{workspace}/rust-toolchain.toml")
                }
            })
            .collect();
        let python_files = serde_json::to_string(&files).expect("valid paths");
        let hash_args = files
            .iter()
            .map(|file| format!("'{}'", file.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(", ");
        let key = format!(
            "rustup-${{{{ runner.os }}}}-${{{{ runner.arch }}}}-${{{{ hashFiles({hash_args}) }}}}"
        );
        let _ = write!(
            out,
            "      - name: Verify fixed Rust toolchains\n        run: |\n          python3 - <<'PY'\n          import re, sys, tomllib\n          for path in {python_files}:\n              try:\n                  with open(path, 'rb') as source:\n                      channel = tomllib.load(source).get('toolchain', {{}}).get('channel')\n              except (OSError, tomllib.TOMLDecodeError) as error:\n                  sys.exit(f'Invalid Rust toolchain {{path}}: {{error}}')\n              if not isinstance(channel, str) or not re.fullmatch(r'[0-9]+\\.[0-9]+\\.[0-9]+', channel):\n                  sys.exit(f'Rust toolchain must use a fixed x.y.z channel: {{path}}')\n          PY\n      - name: Restore Rust toolchains\n        id: rust-toolchain-restore\n        uses: actions/cache/restore@{TOOLCHAIN_CACHE}\n        continue-on-error: true\n        with:\n          path: |\n            ~/.rustup/toolchains\n            ~/.rustup/update-hashes\n          key: {key}\n"
        );
        Some(key)
    } else {
        None
    };
    for workspace in &rust.workspaces {
        run_in(out, RUSTUP_SHOW, workspace);
    }
    if let Some(key) = toolchain_key {
        let _ = write!(
            out,
            "      - name: Save Rust toolchains\n        if: github.event_name == 'push' && steps.rust-toolchain-restore.outputs.cache-hit != 'true'\n        uses: actions/cache/save@{TOOLCHAIN_CACHE}\n        continue-on-error: true\n        with:\n          path: |\n            ~/.rustup/toolchains\n            ~/.rustup/update-hashes\n          key: {key}\n"
        );
    }
    let _ = write!(
        out,
        "      # 1 つの cache を全 workspace で使う。PR は復元だけにして cache を汚さない。\n      - uses: {RUST_CACHE}\n        continue-on-error: true\n        with:\n          workspaces: |\n"
    );
    for workspace in &rust.workspaces {
        let _ = writeln!(out, "            {workspace}");
    }
    let _ = writeln!(out, "          shared-key: {shared_key}");
    out.push_str("          save-if: ${{ github.event_name == 'push' }}\n");
    for check in RustCheck::ALL {
        if job.is_some_and(|job| !job.checks.contains(&check)) {
            continue;
        }
        let command = match check {
            RustCheck::Fmt => CARGO_FMT,
            RustCheck::Clippy => CARGO_CLIPPY,
            RustCheck::Test if rust.test_runner == "nextest" => CARGO_NEXTEST,
            RustCheck::Test => CARGO_TEST,
        };
        for workspace in &rust.workspaces {
            run_in(out, command, workspace);
        }
    }
    if job.map_or(!rust.extra_steps.is_empty(), |job| {
        !job.extra_steps.is_empty()
    }) {
        out.push_str("      # 宣言の extraSteps。repo の直下で、同じ cache を使う。\n");
        for (index, command) in rust.extra_steps.iter().enumerate() {
            if job.is_none_or(|job| job.extra_steps.contains(&index)) {
                let _ = writeln!(out, "      - run: {}", quoted(command));
            }
        }
    }
}

fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn run_in(out: &mut String, command: &str, directory: &str) {
    let _ = write!(
        out,
        "      - run: {command}\n        working-directory: {}\n",
        quoted(directory)
    );
}
