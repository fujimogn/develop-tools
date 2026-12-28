# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.1] - 2026-12-28

### Changed

- Update the Nextest installer to `taiki-e/install-action` v2.91.11 in the test and release workflows and generated Rust CI. This installer release only updates the latest-version entries for tombi, release-plz, mise, and d2. The Nextest pin stays at 0.9.154.
- Refresh the generated-workflow test fixtures to match Develop Tools Action v0.3.14.

## [0.8.0] - 2026-12-28

### Changed

- `develop-docs-check` now fails when the same explicit HTML anchor is defined more than once in a Markdown file. The error lists every occurrence line. Keep one definition per anchor to pass the check.
- Update the pinned Rust toolchain to 1.101.0.
- Update `child-tree` and its platform crates from 0.2.2 to 0.2.6, `libc` to 0.2.192, `plist` to 1.11.0, `ureq` to 3.6.1, and `ureq-proto` to 0.7.3.
- Update the Nextest installer pin to `taiki-e/install-action` v2.91.10 in the test and release workflows and generated Rust CI.

### Fixed

- On Unix, `run-heavy-check` releases its slot when the supervised process group has stopped, even if a daemon left the group and still holds an inherited descriptor. Nested checks inside the group still reuse the slot. Unset `DEVELOP_HEAVY_CHECK_SLOT_FD` when starting a daemon that will run checks after the slot has been released.

## [0.7.0] - 2026-12-22

### Added

- `develop-docs-check` rejects tracked `.py` files in every docs profile. Declare exceptions with a path and a reason in `python.allowed` in `.config/develop-tools.json`. Skills with a valid `UPSTREAM.md` record are exempt.

### Fixed

- Reclaim resolver cache locks held by zombie processes on macOS and Linux while preserving locks held by running or stopped processes.
- Release pushes keep annotated tags local until required CI checks pass, and version bumps stay bound to the commit verified by platform checks.
- README examples use the current `.config/develop-tools.json` manifest path.
- Report heavy-check command start failures separately from slot errors, retain RAM reservations when safe recovery cannot be confirmed, and reject symlinked standalone figure outputs.
- Release commands point to the local LLM settings for fallback recovery and use a neutral platform-check bundle prefix. Local tool version warnings use the same version format as release tags.
- Validate heavy-check admission and RAM disk budgets independently, and reject conflicting or retired manifest locations consistently in file-name checks, CI dependency checks, and changelog migration.
- Mini macOS preflight prepares the repository's pinned Bun version before setup when `platformCheck.bun` is enabled.
- `resolve bin-dir` restores a cached release when any of its executables is missing.

## [0.6.43] - 2026-12-21

### Changed

- CI installs tools with taiki-e/install-action v2.91.5.

### Added

- `evidence-figure` draws `kind = "breakdown"`: one stacked bar per row with the counts of 2–4 categories (names, order and color roles declared in the TOML), a short note and a source, every category and the row total shown in text even when a count is 0, in both locales and as a light-dark pair.

### Fixed

- `run-heavy-check` stops with exit 2 and a usage hint when the first word is an unknown option (for example `--status`), instead of queueing it as a command; use `run-heavy-check status [--json]`, or put `--` before a command that starts with `-`.

## [0.6.42] - 2026-12-20

### Added

- On Windows (MSYS2 or Git for Windows bash), `resolve` uses the tool found on `PATH` when the pinned release has no Windows asset and `DEVELOP_TOOLS_BIN_DIR` is unset, and says so in one line. macOS and Linux still use the pinned release.

### Changed

- `ci-change-scope` now proves root `.env.tpl` and `bunfig.toml` only for Bun 1.5.0 (was 1.4.5); its dotenv auto-load and test discovery were re-checked on Linux. The bundled `.bun-version` is 1.5.0.
- `child-tree` is raised to 0.2.2, which drops the old `windows-sys` 0.61 from the lockfile.
- `windows-sys` is raised to 0.101 (used to check whether a process is still running on Windows).
- Updated Rust dependencies to the latest compatible versions (cc, jobserver, zlib-rs, block-buffer, libc floor).
- On Windows, child process trees are held with [child-tree](https://github.com/fujimogn/child-tree) v0.1.1 instead of a hand-written Job Object: the child starts suspended and joins the job before it runs, so no descendant can start outside it.
- On Windows, child-tree moves to 0.2 from crates.io, and a child that exits within its deadline leaves its descendants running, as on Unix; only the waits that stop the group on exit stop them.

### Removed

- The source tree no longer ships `.cargo/config.toml` with `global-min-publish-age`; dependency updates are no longer delayed by publish age.

## [0.6.41] - 2026-12-19

### Added

- The public CLI builds on Windows (x86_64 MSVC). Child process trees are stopped with a Job Object; tools that are not supported on Windows exit 69 with `windows_unsupported` before writing anything.

- `release platform-check --target macos` accepts `--host <ssh alias>` to run the check on another mac (default `mini`); the record names the host it ran on, and `release` accepts such records.
- `evidence-figure` accepts a top-level `locale` (`ja` by default, or `en`) that sets the language of the fixed labels in every figure kind; text written in the TOML is never translated.
- `evidence-figure` draws a light and dark pair (`theme.mode = "light-dark"`, `render-pair`) for comparison, comparison-no-aa and match figures, not only hub and nested.

### Fixed

- The comparison figure label "A/A 最大絶対対差" had a doubled character and claimed a maximum the tool cannot know. It now reads "A/A 絶対差" ("A/A absolute difference" in English). Committed comparison SVGs change by this one line.

## [0.6.40] - 2026-12-19

### Fixed

- `check-release-version` no longer rejects a `.cargo/config.toml` whose `[registry]` table only sets `global-min-publish-age` (the Cargo 1.100 dependency cooldown). It only delays new resolutions and does not change where dependencies come from. Other `[registry]` keys are still refused.

### Changed

- Building from source now requires Rust 1.100 or later (`rust-version` raised from 1.85).

## [0.6.39] - 2026-12-18

### Added

- Let each repository restyle every `evidence-figure` kind. Named color roles, the font, corner radii and line width can be set once in `.config/evidence-figure.toml` and per figure in `[theme]`, with `[theme.dark]` for dark outputs. Changing the style makes `check-dir` report affected figures as stale. Default comparison, match and layout output is unchanged.

### Changed

- Draw the hub and nested diagrams of `evidence-figure` in the same slate colors, font and default accent (`#0369a1`) as the bar and match figures. A topology `[theme]` no longer needs `accent` next to `mode`.

## [0.6.38] - 2026-12-18

### Fixed

- Run the CLI tests with cargo-nextest in the Test and Release workflows and in the development instructions. Tests that supervise child processes need one process per test, and plain `cargo test` failed them, which left v0.6.37 without Release assets.

## [0.6.37] - 2026-12-18

### Added

- Check paths and `bin/` commands written in current Markdown in `develop-docs-check` (rule `path`). Words in code spans and shell fences whose first segment is a tracked directory next to the document or one of its parents must name a tracked file or directory, a Cargo bin target, or a path that Git ignores. Records, plans, ADRs, designs, fixtures, TODO, CHANGELOG, OpenSpec and templates are skipped, as are placeholders and lines marked `<!-- path-ok: reason -->`. Findings are warnings, except in `--staged` and `--range` when the change removed or moved the referenced path; a line that explains a removal (such as 「作らない」「撤去」「旧」) and a path Git cannot judge for ignore stay warnings, and the message points to the marker. Mentions of 「子repo」「他repo」 now also mark another repository, which widens the existing `bun run` exclusion the same way.
- Warn in `develop-docs-check` when every task of an active OpenSpec change is checked, so the change can be archived. Only `[x]` counts as done; `[-]` and other marks count as open. The exit code does not change.
- Add `run-test-ramdisk` for optional local macOS test storage with separate scratch and fixture directories, bounded cleanup, and an SSD path when RAM preparation is unavailable. The account's RAM volumes hold at most 3/8 of physical memory and 4 volumes by default. A reservation left by a run that died is recovered by a later run, also when the run died during a disk change. Diagnostics use documented reason codes. `run-test-ramdisk status [--json]` shows each reservation and what the next run will do with it, without a lock. `--supports-protocol N` tells a caller whether the build accepts `--protocol N`. On the normal path a run starts 14 child processes, 13 disk commands and the callback (39 in the first build, also counting the callback), and reads the rest of the disk state in-process, about 1.2 s less per run on a MacBook Pro. On SSD the callback is supervised as before; only on the RAM volume does it take the terminal's foreground, end on a job-control stop such as Ctrl-Z (exit 146), and have processes it left in its group stopped before the volume is released.
- Accept the per-machine `testRamdiskMib` and `testRamdiskVolumes` overrides for `run-test-ramdisk` in `heavy-check-slot.json`. Update `run-heavy-check` on a machine before declaring them there, since older versions reject unknown keys.

### Changed

- `run-heavy-check` keeps a cancellation signal ignored when it inherited the ignore. Started under `nohup` or with `&` from a non-interactive shell, it does not take SIGHUP or SIGINT as a cancellation, and its worker and payload inherit the ignore.

### Fixed

- Keep running check names visible in `run-heavy-check status` when a stale wait record refers to a reused PID.

### Removed

- Retire the Agent Room Shipper acceptance receipt in `check-release-version` and its private record-only mode in `ci-change-scope`. Regular CI classification and pre-push release-tag validation continue to apply.

## [0.6.36] - 2026-12-15

### Added

- Pass `DEVELOP_TEST_WORKERS` to local `run-heavy-check` children. It is the maximum total number of test processes a single check can run concurrently. The caller can override it independently, and the host's `nextestTestThreads` supplies the default when configured.
- Add `run-heavy-check status [--json]`. It reports the configured slots, running checks, number of waiting checks and how long the first check in line has waited, without joining the queue or taking a slot. To run a command that is itself named `status`, use `run-heavy-check -- status`.

### Changed

- Recognize cargo-nextest 0.9.154 in generated Rust CI. Regenerate the managed workflow with the matching generator.
- Refresh locked dependencies, including rustls 0.23.49 and AWS-LC 1.20.0.
- Verify CHANGELOG commit links in batches in `develop-docs-check`, so large changelogs no longer start Git once or more per link. The accepted and rejected links are unchanged.
- Apply the host's test thread limit in the macOS check that `release check` and `release platform-check` run on mini, instead of a fixed limit of 8.

### Fixed

- Start the 75-minute limit of the mini macOS check when the check acquires a slot. Waiting for a slot has its own two-hour limit and exits with 75 (infrastructure unavailable) instead of failing the candidate.
- Keep waiting for GitHub CI when a single `gh` query fails in `release check` or `release push`. The command reports the first failure, retries on the next poll within the existing limit, and fails if no result is available by then.

## [0.6.35] - 2026-12-15

### Added

- Pin CLI v0.6.35, set `ci.fileNameCheck: "changed"`, and regenerate the managed CI and pre-commit hook to check added names and rename or copy destinations. To run the same check directly, pass `--new-names-only` with `file-name check --staged` or `file-name check --range BASE HEAD`. The range check reads its configuration from HEAD.
- Record the repository, command category, and completion in the local `run-heavy-check` wait log. Keep the existing acquisition fields and rotate the log at 4 MiB.

### Changed

- Update the nextest installer pin recognized in generated Rust CI by `ci-change-scope` to `taiki-e/install-action` v2.91.1. Regenerate the managed workflow to match this pin.
- Use Bash and awk for the Bun fallback and pinned Rust toolchain check in generated CI, and for Bun version resolution in the shared platform-check Action. To remove the Python requirement, pin CLI v0.6.35, regenerate managed CI, and update the reusable Action reference to a release with the new Bun check. `ci-change-scope` recognizes both the old and new Bun setup steps during migration.

### Fixed

- With `run-heavy-check` v0.6.35, changes to the host account's `~/.config/develop-tools/heavy-check-slot.json` apply to queued checks in ticket order. A reduction waits for running checks to finish until usage drops below the new limit. Child processes receive the Cargo and nextest settings in effect when they acquire a slot.
- Allow new files under existing directories with legacy names when using `--new-names-only`. New or renamed directories must pass naming checks. For a new Git ref with an all-zero BASE, the range check still checks the entire HEAD tree.
- Pass GitHub authorization headers to curl through standard input so tokens stay out of command-line arguments.

### Notes

- `run-heavy-check` reads `slots`, `cargoBuildJobs` and `nextestTestThreads` from the host account's `~/.config/develop-tools/heavy-check-slot.json`. Each host can set its own values there.

## [0.6.34] - 2026-12-12

### Added

- Add hub and nested topology diagrams to `evidence-figure`, with optional accent colors and light/dark SVG pairs that `check-dir` verifies byte for byte.
- Set `release.macosPreflight` to `"mini-only"` to require a successful native macOS check for the exact integration commit before a version bump and skip GitHub-hosted macOS jobs with a compatible Action. Other declared platforms keep their GitHub checks.
- Run `release platform-check --target macos --sha <full commit SHA> --json` to check a committed candidate before pushing it. The JSON result includes the commit, check plan, and available stage and native runner evidence.
- Use `platformCheck.command` to run a repository's own check from its root in place of the built-in Cargo checks. Declare an argument array and use compatible CLI and Action versions. This option cannot be combined with `cargoWorkspace` or `runIgnored`.

### Changed

- Keep direct macOS check records for 30 days after completion and reclaim older completed records without removing version-bump evidence or reusing attempt IDs.
- Clarify that `file-name check` reads configuration from the Git index in both modes. Stage changes to `fileNames` in `.config/develop-tools.json` before running the check, including with `--tracked`.

### Fixed

- Check that a version bump keeps the verified commit as its parent and contains only the expected release changes before tagging.
- Report confirmed macOS check infrastructure failures, such as an unavailable connection or verified host toolchain or log-storage failure, with exit status 75. Candidate failures and checks that exceed the SSH execution deadline exit with status 1.
- Preserve the active check slot when repository checks invoke `run-heavy-check` from within a macOS check.
- Reject overlong topology labels before rendering and report how to restore the source of orphaned light/dark SVGs.

## [0.6.33] - 2026-12-12

### Added

- Allow repositories to set `release.macosPreflight` to `"mini"` for macOS release checks. `release check` records the result for the exact commit, and the version bump requires that record alongside any required GitHub jobs. GitHub remains the default.
- Recognize the optional `platformCheck.cpu: "generic"` declaration for reproducible Cargo checks, and require the matching CPU policy in mini macOS preflight results for the exact release commit.
- Recognize the optional `ci.fileNameCheck` declaration for running naming checks in an existing common CI job.
- Allow names such as `1.2.3.md` directly inside directories listed in `fileNames.versionedMarkdownDirectories`.

### Changed

- Limit resident-document annotations to the supported agent profiles.

### Fixed

- Check Git’s temporary index during path-only commits so pre-commit catches naming violations in the selected paths.
- Resume release checks from the latest eligible run for the same commit.

## [0.6.32] - 2026-12-10

### Changed

- `check-staged-docs` and `develop-docs-check --staged` exit 0 when TODO or CHANGELOG findings are limited to layout and size warnings. Invalid public history references still exit 1. `develop-docs-check --tracked` and `--range` still enforce formatting and size limits.
- Reuse a verified slot for nested host checks and record the reuse. Reject invalid markers before joining the FIFO when safe state exists. When a sandbox cannot prepare safe state, warn and run the check with the `state-unavailable` context.
- Default Cargo jobs and nextest threads to 8 in `run-heavy-check`, preserving explicit environment values and allowing host overrides in the existing slot configuration. GitHub Actions keeps the caller's parallelism environment unchanged.
- Report per-directory exclusion counts in `file-name check --json` and keep checking Rust module directories above excluded contents.
- Automatically exclude vendored skill directories from `file-name check` using tracked `UPSTREAM.md` records and the existing distribution manifest in receiving repositories.

### Added

- Add `develop-tools file-name` to check staged or tracked names, report migration findings as JSON, and render or check the shared rules table. Repositories can enable rule groups and exclude directories containing generated or imported files.

## [0.6.31] - 2026-12-07

### Security

- Update `serde_json` to 1.0.157 to address RUSTSEC-2026-0649 and RUSTSEC-2026-0650.

### Notes

- Since 0.6.30, a push that changes only Markdown files skips the full test suite in `ci-change-scope --pre-push`. If tests read repository Markdown such as design documents, run those tests in pre-commit or treat Markdown changes as a full-test change in your check entry point.

## [0.6.30] - 2026-12-07

### Changed

- Skip heavy pre-push checks for Markdown-only updates to an existing integration branch. Markdown under any `tests/` or `fixtures/` directory still requires full checks. Use `rg` to find tests that read Markdown outside those directories. Run the relevant tests in pre-commit if they need to catch documentation changes before push.

## [0.6.29] - 2026-12-07

### Added

- Allow repositories to generate CHANGELOG entries from commit subjects at release time with `release.changelog: "git-log"`.

### Changed

- Remove the requirement to list each ADR exactly once in `docs/adr/README.md`. ADR contents, successor references, and broken links are still checked.

## [0.6.28] - 2026-12-07

### Added

- Add comparison figures for measurements without A/A samples and match figures that show results and sources to `evidence-figure`.
- Support Keep a Changelog release headings, English release stamps, and release-note extraction for repositories that opt in.
- Let `ci-change-scope --pre-push` identify documentation-only pushes that can skip heavy checks.

### Changed

- Simplify documentation checks by dropping the TODO item length warning, the complete index requirement, and managed-block checksum matching. Broken links still fail validation.
- Validate documentation folder names against the configured scope and batch Git lookups for commit links.
- Allow generated Rust CI to free runner disk space before building when configured.
- Rename Rust source files to snake_case while preserving command and test target names.
- Update TLS and other Rust dependencies.

### Fixed

- Run heavy checks even when the slot supervisor cannot safely initialize, and report the failure.
- Recognize reusable jobs in workflows that cannot run on push when checking CI coverage.

## [0.6.27] - 2026-12-05

### Fixed

- Wake the Linux `run-heavy-check` supervisor on child exit to reap adopted descendants promptly. Keep the check slot until its process group has stopped.

## [0.6.26] - 2026-12-05

### Added

- Add `evidence-figure` to render comparison cards and layout diagrams from TOML and check committed SVGs byte for byte. Comparison decisions use exact decimal arithmetic at the A/A noise boundary.

## [0.6.25] - 2026-12-04

This release includes the changes from 0.6.24, which did not produce release artifacts.

### Added

- Add `compare-tsrs` to compare normalized diagnostics and report execution failures from pinned TypeScript compilers.
- Add `check-tsrs` to verify that a Bun install root declares and locks the pinned tsrs dependencies and that the installed native compiler reports the expected version.

### Changed

- Read the `run-heavy-check` slot count from `~/.config/develop-tools/heavy-check-slot.json` in the OS account home. Default to one slot when the file is absent or unreadable, and reject invalid settings. Record FIFO wait in milliseconds and the one-minute load average at admission in `wait.jsonl`. When the state directory is unsafe, report the reason, path, and how to choose a valid location.
- Validate generated Rust cache inputs and use pinned `taiki-e/install-action` v2.90.12 in the generated Rust CI.
- Use neutral names in shipped test fixtures and batch Git object-type checks for CHANGELOG commit links.

### Fixed

- Stop the resolver when its temporary directory path is empty instead of expanding the cleanup to `/*`.
- Use a portable success command in the two-slot heavy-check integration test so it runs on Linux and macOS.

## [0.6.24] - 2026-12-04

### Added

- Add `compare-tsrs` to compare normalized diagnostics and report execution failures from pinned TypeScript compilers.
- Add `check-tsrs` to verify that a Bun install root declares and locks the pinned tsrs dependencies and that the installed native compiler reports the expected version.

### Changed

- Read the `run-heavy-check` slot count from `~/.config/develop-tools/heavy-check-slot.json` in the OS account home. Default to one slot when the file is absent or unreadable, and reject invalid settings. Record FIFO wait in milliseconds and the one-minute load average at admission in `wait.jsonl`. When the state directory is unsafe, report the reason, path, and how to choose a valid location.
- Validate generated Rust cache inputs and use pinned `taiki-e/install-action` v2.90.12 in the generated Rust CI.
- Use neutral names in shipped test fixtures and batch Git object-type checks for CHANGELOG commit links.

### Fixed

- Stop the resolver when its temporary directory path is empty instead of expanding the cleanup to `/*`.

## [0.6.23] - 2026-11-25

### Added

- Accept an optional `ci.rust.jobs` declaration that splits the Rust CI checks into several parallel jobs. Each job names built-in checks (`fmt`, `clippy`, `test`) and `ci.rust.extraSteps` indexes; every check and extra step must be assigned to exactly one job. The declaration is rejected when it has a single job, an empty job, an invalid or duplicate name, an unknown check, an out-of-range index, or when it is combined with `ci.recordOnlySkip`.

## [0.6.22] - 2026-11-22

### Added

- Record which annotated release tag adopted a verified AI release-note body. The record is appended to the Git common directory right after the tag is created; a failure to record warns and lets the release continue.

### Fixed

- Match monthly changelog items by title and completion date when extracting release notes, so new items next to a revised existing item are no longer dropped as edits. Only additions whose title and completion date match a removed item are treated as edits; additions that cannot be identified are still excluded with a warning.

## [0.6.21] - 2026-11-18

### Changed

- Treat decision-date and decision-author annotations in resident documents as documentation errors. A matching line now fails a check even if it is the only finding. The documents scanned and the one-finding-per-line rule are unchanged.

### Fixed

- Check relative links in archived specifications as part of the standard documentation scope.

## [0.6.20] - 2026-11-18

### Added

- Read the strict, opt-in `ci.skipDocsOnlyPush` boolean from `.config/develop-tools.json`. It defaults to false and cannot be enabled together with `ci.recordOnlySkip`.
- Support `release.tagPrefix` and declared `release.versionFiles` across release creation and validation. A declared Cargo workspace supplies the version regardless of entry order; repositories without a workspace keep the existing version-file agreement rules. The default tag prefix remains `v`.
- Support `cargo-lock-subset` entries with an explicit `manifest` for independently resolved Cargo lockfiles. Synchronize only the shared workspace packages, preserving independent packages and their versions. Reject unsupported or inconsistent dependency layouts before writing files, without re-resolving dependencies.

### Changed

- Use each previous tag's own release declaration when selecting the release-note base. Notes, changelog stamps and migration accept declared prefixes alongside historical version links, and reject mismatched display tags, URLs and planned tags.
- Remove configured attribution clauses from the input copy sent to AI release-note generation. Preserve the original changelog, code, links and ambiguous text; an omitted actor list leaves the input unchanged.
- Reduce redundant Git processes in pre-push version validation by batching reads of committed files. Ordinary validation does not invoke Cargo metadata, dependency resolution, a build or network access.
- Update the locked `cc` dependency to 1.11.2.

### Fixed

- Validate a pushed release tag against the declaration and version files in the commit being sent. Reject malformed declaration parents and symlinked Cargo configuration paths instead of falling back to historical compatibility. `release push` requires the current declaration on the release branch.
- Preserve safe child-process reason codes together with exit codes or signals in release-version, dependency and documentation checks.
- Reap Git child processes when reading committed version files fails, and avoid probing Cargo files when no version-file declaration requires them.

## [0.6.19] - 2026-11-14

### Added

- Accept `"docsProfile": "public-independent"` in `.config/develop-tools.json`. `develop-docs-check` then keeps link checks, the index rule, size limits, and resident-annotation warnings, and skips the other document rules, including changelog, todo layout, required files, and headings. The profile is one named set. Omitting the field keeps the full rule set. An unknown, empty, or non-string value fails the check.
- Warn, without changing the exit status, when a resident document contains a parenthetical decision note with a date. `TODO.md`, `CHANGELOG.md`, indexed records, and ADRs are excluded. Resident-document paths and `@path` import targets come from one shared reader. Callers still resolve paths. A target counts only when the line starts with `@`, and the trimmed target is non-empty and contains no whitespace.
- Accept `ci.rust.fetchHistory` as a boolean, default false, so a repository can declare a full-history checkout for its Rust CI job. Any other type is rejected. Omitting the field keeps the previous manifest.

### Changed

- Read the release branch in `release`, `release push`, and `check-release-version` from the shared `RELEASE_BRANCH` constant. Help text is unchanged.
- Add `LEGACY_DEFAULT_BRANCH` (`master`), `CI_DEVELOP_BRANCH` (`develop`), and `is_protected_branch`. Protected branches are the release branch and the legacy default branch. A repository that does not declare `integrationBranch` still uses `develop` as the CI push branch.
- Pin the Rust toolchain for this package to 1.100.0. The test-support helper reads Cargo artifact paths from Cargo's JSON output, because Cargo 1.100 does not treat the build-dir layout as a stable interface.
- Update `rustls-webpki` to 0.103.17.
- Remove the unused `publish = false` from `[workspace.package]`.

### Fixed

- Stop treating a numeric range as a date in resident-annotation warnings. A parenthetical that is only a Markdown link label is not a decision note. A decision note that follows a link still warns.

## [0.6.18] - 2026-11-13

### Changed

- Update two Rust dependencies: `errno` to 0.3.15 and `ureq` to 3.5.2.

### Fixed

- Write the archive note of `archive-changelog` in the language selected by `release.notes.language` (English for `en`, Japanese when unset). Reject an unknown language without changing the file.

## [0.6.17] - 2026-11-12

### Added

- Validate English `CHANGELOG.md` entries when `release.notes.language` is `en`, including ASCII date parentheses, optional supplements and version stamps. Monthly version subsections must have dates in the enclosing month, and stamped entries must match the subsection version.
- Extract Release notes from dated version subsections under monthly headings. Render entry titles without dates or version stamps while preserving supplements, bodies and fenced examples.
- Stamp English unreleased entries with Release links and move them into the target version subsection, preserving continuation lines and nested content. The subsection must already contain a summary paragraph.
- Allow unreleased entries from earlier months to move into the current version subsection; reject entries dated after that subsection.
- Validate implementation links in entries being moved before writing release files.

### Changed

- Update six Rust dependencies: `const-oid` to 0.10.3, `crc32fast` to 1.5.5, `itoa` to 1.0.19, `rustls-pki-types` to 1.16.0, `syn` to 3.0.10 and `webpki-roots` to 1.0.12.

### Fixed

- Archive English changelog entries by date, including stamped entries and supplements. Keep entries from the same day together and preserve entries whose dates cannot be parsed.
- Accept the generated pinned checkout step with `persist-credentials: false` in the CI dependency proof and reject every other checkout step, including one without `with`.

## [0.6.16] - 2026-11-10

### Added

- `release <bump> --first-release-base <full OID>` builds the first Release of a repository that has a monthly `CHANGELOG.md` and no previous tag. The body comes from the items added since the given commit or tree, and every item marked `/⏳` must match the body. When the base is ambiguous or the body is empty, `release` makes no version commit and no tag.

## [0.6.15] - 2026-11-10

### Fixed

- Accept `CHANGELOG.md` items whose title contains bold text, such as `- **Shorten the config to **9 lines**（YYYY-MM-DD）**: Summary`. 0.6.14 rejected them. Bold text in an item body is still not read as the title, date or version stamp.

## [0.6.14] - 2026-11-10

### Added

- Add the `changelog-migrate` binary to `develop-release`. It plans version stamps for existing `CHANGELOG.md` items from the git history and writes them only for a fixed input with no held items. It is not part of the Release assets; build it from source.
- Accept the stamped title forms `- **Title（YYYY-MM-DD/⏳）**`, `- **Title（YYYY-MM-DD/vX.Y.Z）**` and `- **Title（YYYY-MM-DD/[vX.Y.Z](Release URL)）**` (full-width parentheses) when `release.changelogStamp` is declared. `release` writes the Release link when it stamps an item.

### Changed

- Raise the `CHANGELOG.md` size limit to 360,000 bytes. The archive target stays at 80% of the limit.
- `release-notes <tag>` reads only `release.changelogStamp` from the end commit, and rejects the older forms when it is `true`.

### Fixed

- Stop reading bold text in an item body as the item title, date or version stamp.
- Stop printing the `origin` URL, which can carry a token, in repository resolution errors.
- `release-notes render --repo` uses the given repository instead of resolving `origin` again.

## [0.6.13] - 2026-11-09

### Added

- Add `ci-change-scope` with its dependency proof mode to the public CLI binary set.

### Changed

- The `resolve` script downloads release assets through the authenticated GitHub API when `GITHUB_TOKEN` or `GH_TOKEN` is set, and retries transient failures with a bounded limit. Without a token it keeps using the public download URL. A token failure no longer falls back silently to anonymous access. Checksum verification is unchanged.

## [0.6.12] - 2026-11-06

### Changed

- Check only the link at the end of an entry's first line as the CHANGELOG commit link. Commit links in the middle of an entry or on continuation lines are ordinary references, and labels made only of digits (such as ADR or run numbers) are no longer taken for commits. Release bodies apply the same rule to the original first line.
- Raise the AI release-note input capacity to 256 KiB. Cost estimates now use the higher price tier when the input may exceed 100K tokens, the per-request cost limit stays at USD 1, and the JSON output budget is larger.
- Clarify when release-note callers must stop before tagging, how to reuse render fallback bodies, and how verified input items supply trailing commit links.

### Fixed

- Fix `run-heavy-check` on Linux leaving zombies of descendants that moved to another process group; the supervisor now reaps every adopted child while it runs. The slot is still held until the worker group is confirmed gone.
- Fix the heavy-check handshake on macOS failing with `EINVAL` when the supervisor closes the socket right after the acknowledgement.

## [0.6.11] - 2026-11-06

### Fixed

- Fix `run-heavy-check` on macOS reporting a failed stop after cancellation: a process group that only contains unreaped zombies returns `EPERM` there, which is now treated as still stopping until the existing confirmation budget ends. The slot is still held until the group is confirmed gone.
- Fix the heavy-check handshake failing on macOS when the worker closes its socket right after acknowledging the slot.

### Notes

- Version 0.6.10 has a tag only; no GitHub Release was created because the macOS runtime tests failed.

## [0.6.10] - 2026-11-06

### Fixed

- Fix the heavy-check harness failing to compile on macOS because its `openpty` arguments used const null pointers instead of mutable null pointers.

### Notes

- Version 0.6.9 has a tag only; no GitHub Release was created because the macOS build failed.

## [0.6.9] - 2026-11-06

### Added

- Add `run-heavy-check` to the prebuilt archives. It queues heavy checks in FIFO order for the OS account, validates inherited slots for nested checks, and keeps the slot while supervised descendants remain alive.
- Preserve command arguments, binary standard input and payload output through `run-heavy-check`, with waiting progress on stderr and optional JSON Lines timing events on a dedicated file descriptor.
- Add `release-notes render --from <tag> --to <full-commit-SHA> --tag <version>` to generate a release body from fixed inputs without creating commits, tags or GitHub Releases. Standard output contains only the body; the final stderr line contains a JSON diagnostic.
- Record AI release-note fallback reasons in `release-notes-fallback.jsonl` in the common Git directory. Each entry contains only a timestamp, tag and reason code; a warning identifies recording failures.
- Accept the optional `ci.recordOnlySkip` declaration for repositories that use generated CI to skip heavy jobs for qualifying documentation-only pushes.

- Validate trailing CHANGELOG commit links against fixed Git history, including staged documentation checks.
- Add verified commit links to AI-generated Release notes from cited input items, and reject invalid links before creating the release commit or tag.

### Fixed

- Select legacy CHANGELOG stamps by release version and remove their metadata before AI summarization. Reject ambiguous legacy stamps before creating a version commit, including stamps carried over from the previous tag.
- Read fixed release-note inputs from the repository root when invoked from a subdirectory, and use stable diagnostic codes for invalid inputs.

### Notes

- Store the account-wide heavy-check state in `~/.cache/develop-tools/heavy-check`.

- Checks only share the account slot when their entry points invoke `run-heavy-check`. Explicit headless sandbox execution uses an isolated slot, and GitHub Actions runs the payload without the local account lock.
- Terminal foreground restoration covers normal completion and INT/TERM/HUP exit paths. Coordinated job-control stop/resume handling is not guaranteed.

## [0.6.8] - 2026-11-05

### Changed

- Repositories that declare `release.changelogStamp: true` use a compact CHANGELOG title: `- **Title** YYYY-MM-DD/vX.Y.Z: summary` once released and `- **Title** YYYY-MM-DD ⏳: summary` while unreleased. `release` rewrites ` ⏳` to `/vX.Y.Z` in the version commit, and the parenthesized stamp form is no longer written.
- The CHANGELOG checks (`check-staged-docs`, `develop-docs-check`) read `release.changelogStamp` from the manifest and accept only the compact title in those repositories. Repositories without the declaration keep the parenthesized date form and the same messages.
- `archive-changelog` reads dates from both title forms.
- Release notes select items by the compact `/vX.Y.Z` stamp and remove compact dates and markers before sending items to the model.

## [0.6.7] - 2026-11-05

### Added

- `.config/develop-tools.json` accepts an optional `ci.bun.test` declaration (`command`, `shards`, and optional `prepareUses` and `build`) so the distributed CI can run Bun tests as sharded jobs instead of `test:fast`.

### Changed

- AI release notes are told not to add effect, speed, numeric, or comparison claims that are absent from the input, and not to weaken its limitations or qualifications.

### Fixed

- `release` with `release.notes` declared no longer stops on the first release of a repository without any tag: it skips inference and uses the version's CHANGELOG section as the tag message.
- Public AI release notes and package checks reject internal names with English plural suffixes while preserving strict word boundaries.
- Prevent duplicate parallel downloads on Ubuntu 26.04 by requiring a directory creation receipt when acquiring resolver locks with uutils coreutils.

## [0.6.6] - 2026-11-04

### Added

- Support AI release notes with `release.notes.language: "en"`, including the version-section input, English compare guidance and the same public output checks.
- `archive-changelog` archives the oldest dates of the current month when archiving every older month still leaves `CHANGELOG.md` over the limit. The newest date stays in place.

### Fixed

- AI release notes no longer fall back with `response_rejected` because thinking used up the output limit: the release-notes request disables thinking and allows up to 16,000 output tokens.
- Date archiving in `archive-changelog` keeps unindented lines and moves a continuation after a blank line together with its entry.
- `changelog-additions` release notes leave out rewrites of older entries: additions in the same change run as a removed entry are treated as edits and reported with a warning.
- `changelog-additions` reads a removed horizontal rule (`---`) in the diff as body text, not as a file header.

## [0.6.5] - 2026-10-27

### Added

- Add `inspect-adr` for full repository ADR validation.

### Changed

- Honor `includePublic` in release inventories while preserving legacy snapshots.

## [0.6.4] - 2026-10-25

### Changed

- `resolve` no longer reads a root `.develop-tools.json`. A file left only at that path fails and names `.config/develop-tools.json` as the place to move it. Both files still fail.
- The version pin, secret declaration, ADR, and lefthook lookups read only their `.config/` locations. A file left only at a retired root location (or `config/` for secret declarations) fails and names the new path; the old paths are still checked so duplicates are reported.

## [0.6.3] - 2026-10-24

### Added

- `island-docs` reads the scope table copy from `.config/island-docs-scopes.json` or `config/island-docs-scopes.json`. It fails when both exist, even with the same bytes, and when the copy is not a regular file (a symlink is refused).

### Fixed

- With `release.notes.language: "en"`, the compare line at the top of the Release body reads `Compare:` instead of the Japanese heading.
- `check-release-version` no longer fails in a repository whose manifest declares no `release.versionFiles` (for example a repository without versions): it prints one line to stderr and skips the working-tree check. A broken declaration still fails, and tags sent with `--pre-push` are still checked.
- `release push` in a repository whose integration branch is `main` no longer stops when the tip of `main` has moved past the release commit and carries no version tag. It pushes the tag for the version declared at `main`, after checking that the tag commit is an ancestor of `origin/main` and that every `main` push run for that commit succeeded.

## [0.6.2] - 2026-10-23

### Added

- Look for the version-pin manifest at `.config/develop-tools.json` first and at `.develop-tools.json` second. `resolve`, `release`, `check-release-version`, the staged ADR check and `develop-docs-check --check-local-version` share this lookup, and each one stops when both files exist (for `release` and `check-release-version`, a broken symlink counts as present). `develop-docs-check --check-local-version` exits 2 in that case and stays silent on other read errors, as before.
- `develop-secrets` documents `.config/develop-secrets.jsonc` as the default declaration path. Tools that search a repository for the declaration try `.config/develop-secrets.jsonc`, then `.develop-secrets.jsonc`, then `config/develop-secrets.jsonc`, and fail when more than one exists.
- `release.notes` in the manifest selects how `release` writes the Release body: `changelog-additions`, `changelog-section` (the dated section of the version; a missing, duplicated or empty section stops `release` before it writes anything) or `ai` (one summary request with a `fallback`). With `release.notes`, `release` writes the body into an annotated tag, prints the body and its source, and accepts `--no-ai` to skip the request. See the README for the fields and the environment settings.
- With `mode: "ai"`, the items are scrubbed of dates, commit SHAs and URLs and numbered before the request, and the summary is used only when it passes the output checks (forbidden terms, internal names for `audience: "public"`, URLs, tokens and item references outside the input). Items the summary leaves out are pointed to through a compare link at the end. Every request, including a timed-out or truncated one, writes one row to the usage ledger.
- `release check` validates the `release.notes` declaration and, in a repository that declares `mode: "ai"`, reports which environment settings are present.
- Ship `release-notes` in the Release archives.
- The manifest accepts `ci.bun.ciInstall`, so a Bun CI job can run the repository's `ci:install` script instead of the default install.
- The manifest accepts a list of paths in `platformCheck.cargoWorkspace` and a nextest filterset in `platformCheck.runIgnored`, matching the platform check workflow.

### Changed

- The `changelogStamp` of `release` also stamps `（未リリース）` without a date and keeps any note before `、未リリース）`, replacing only that suffix with `v<version> で prod 反映）`.

### Fixed

- When `release` has moved the main branch but cannot create the tag, it stops, says which refs it moved, and prints the command that creates the tag (with the body, for an annotated tag) before `release push`.
- With `mode: "changelog-section"`, `release` keeps leading whitespace in the version section and reports a missing `CHANGELOG.md` with its own message.
- Version parsing rejects signs and other non-digit characters (for example `+1.2.3`), and reading release notes from `CHANGELOG.md` recognizes a code fence only from a run of its opening character.

## [0.6.1] - 2026-10-21

The `v0.6.0` tag has no Release: its Test run failed and its Release workflow did not start. 0.6.1 is the first release with prebuilt archives.

### Fixed

- Install Bun in the Test and Release workflows. `cargo test` reads a generated `.env` back with Bun's dotenv parser, so the Test run for 0.6.0 failed on both runners, and the Release build would fail the same way. The tests now document that they need `bun` (the version in `.bun-version`) on `PATH`.
- Pass `TEST_SHELL` to `tests/resolve.sh` as an absolute path in the workflows and the README. The missing-command cases run the resolver with a restricted `PATH`, where a bare `bash` or `dash` is not found.

## [0.6.0] - 2026-10-21

### Added

- Publish the tools from the public `fujimogn/develop-tools` repository. Each Release carries prebuilt archives for `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin` and a `SHA256SUMS` file, and its body is the matching section of this changelog.
- `resolve` fetches the version pinned in `.develop-tools.json`, verifies the archive against both the published and the pinned SHA256, and caches the binaries.

### Changed

- Fetch the tools from public Releases without a token. Earlier versions were distributed only from a private source.

Versions before 0.6.0 were not published.
