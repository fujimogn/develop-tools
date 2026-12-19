#[cfg(windows)]
fn main() {
    develop_tools_core::platform::windows_unsupported("run-test-ramdisk")
}

#[cfg(unix)]
fn main() {
    unix::main()
}

/// Unix の process group・signal・RAM disk に依る本体。Windows では入口で止まる。
#[cfg(unix)]
mod unix {
    use std::io::Write;

    use develop_tools_core::{
        cli_help::Help,
        test_ramdisk::{Options, SUPPORTED_PROTOCOLS, run, status, supports_protocol},
    };

    pub fn main() {
        let arguments: Vec<_> = std::env::args_os().skip(1).collect();
        match arguments.as_slice() {
            [argument] if argument == "--protocol-version" => {
                for version in SUPPORTED_PROTOCOLS {
                    println!("{version}");
                }
            }
            [argument, version] if argument == "--supports-protocol" => {
                match version
                    .to_str()
                    .and_then(|version| version.parse::<u32>().ok())
                    .filter(|version| *version > 0)
                {
                    Some(version) => {
                        std::process::exit(if supports_protocol(version) { 0 } else { 1 })
                    }
                    None => invalid(&format!(
                        "--supports-protocol {}: expected a positive integer",
                        version.to_string_lossy()
                    )),
                }
            }
            [argument] if argument == "status" => std::process::exit(status(false)),
            [argument, flag] if argument == "status" && flag == "--json" => {
                std::process::exit(status(true))
            }
            [argument, ..] if argument == "status" => invalid("status takes only --json"),
            [argument] if argument == "--help" || argument == "-h" => print!("{}", help()),
            _ => match Options::parse(arguments) {
                Ok(options) => std::process::exit(run(options)),
                Err(error) => invalid(&error),
            },
        }
    }

    fn invalid(error: &str) -> ! {
        let _ = writeln!(
            std::io::stderr(),
            "run-test-ramdisk: invalid_arguments: {error}. See --help."
        );
        std::process::exit(2);
    }

    fn help() -> String {
        Help::new(
            "run-test-ramdisk --protocol 1 --size-mib N --repo NAME --check NAME [--fixture NAME]... -- COMMAND [ARG...]\n       run-test-ramdisk status [--json]\n       run-test-ramdisk --supports-protocol N\n       run-test-ramdisk --protocol-version",
            "Run a local macOS test callback with optional RAM-backed storage. A preparation failure can fall back to SSD when the tool can confirm that it left no live disk behind. `--supports-protocol N` exits 0 when this build accepts `--protocol N` and 1 when it does not. `--protocol-version` prints each accepted version on its own line. `status` reads each RAM reservation of this account without a lock and reports what is left over and what the next run will do with it.",
            "Linux and CI run the callback on SSD. Pass a size in MiB (1–6144) and names of 1–32 lowercase ASCII letters or digits separated by single hyphens. Diagnostics are stderr lines `run-test-ramdisk: <code>: <detail>`; the README lists the codes. Set DEVELOP_TEST_RAMDISK_TIMING to a file path outside the RAM disk to append `run-test-ramdisk: timing: run=<run> stage=<stage> ms=<ms>` lines. Timing is skipped if the file cannot be written.",
            "macOS only: an owner-only state directory and one temporary APFS RAM volume per run. The protocol queries, status and help write nothing.",
        )
        .exit("The callback's exit status or 128 plus its signal. 1 for a setup or cleanup failure when the callback has no failure code to preserve. 2 for invalid arguments. status: 0 when nothing is left over, 3 when the next run recovers every leftover, 4 when a leftover needs a person, 1 when status could not be read.")
        .render()
    }
}
