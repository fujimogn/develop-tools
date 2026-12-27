# develop-tools

Command-line checks for repository documentation, staged changes, secret declarations and release versions. Each tagged version is published as a GitHub Release with prebuilt archives and a `SHA256SUMS` file.

Supported targets:

- `x86_64-unknown-linux-gnu` (Linux x86_64)
- `aarch64-apple-darwin` (macOS arm64)

## Install with the resolver

The `resolve` script fetches the version pinned in the calling repository, verifies it, caches it and runs the requested binary. Commit `.config/develop-tools.json` relative to the repository root:

```json
{
  "version": "0.6.0",
  "sha256": {
    "x86_64-unknown-linux-gnu": "<64 lowercase hexadecimal characters>",
    "aarch64-apple-darwin": "<64 lowercase hexadecimal characters>"
  }
}
```

Copy `resolve` into the repository and run it from the repository root:

```sh
./resolve <pre-commit|pre-push|ci|release> <binary> [args...]
./resolve bin-dir <pre-commit|pre-push|ci|release>
```

- The resolver downloads `develop-tools-v<version>-<target>.tar.gz` and `SHA256SUMS` from the `v<version>` Release. The archive must match both the published `SHA256SUMS` line and the `sha256` pinned for the target; any mismatch fails without extracting the archive.
- Verified binaries are cached in `${XDG_CACHE_HOME:-$HOME/.cache}/develop-tools/<version>/<target>`, and later runs reuse the cache without downloading. `bin-dir` prints that directory instead of running a binary.
- Set `DEVELOP_TOOLS_BIN_DIR` to use binaries from a local directory instead. The resolver fails if the requested binary is not there.
- The pinned release has no Windows binaries yet. Under MSYS2 or Git for Windows bash, when `DEVELOP_TOOLS_BIN_DIR` is unset, the resolver uses `<name>.exe` or `<name>` found on `PATH` (`bin-dir` prints the directory of `develop-tools`), and stops as an unsupported target when the tool is not there.
- When the tools cannot be fetched (no network, a missing asset or an unsupported target), `pre-commit` prints a notice and skips the check so that CI checks it instead. `pre-push`, `ci` and `release` fail.

The resolver needs `curl`, `tar`, `jq` and `sha256sum` or `shasum`. In GitHub Actions, [`fujimogn/develop-tools-action`](https://github.com/fujimogn/develop-tools-action) runs the same resolver and adds the cache directory to `PATH`.

## Binaries

| Binary | Purpose |
|---|---|
| `develop-docs-check` | Check local Markdown links, anchors and size limits, and reject undeclared `.py` files. Duplicate explicit HTML anchors fail the check and report every occurrence line. |
| `check-staged-docs` | Warn about layout and size in staged `TODO.md` and `CHANGELOG.md`. Invalid public history references or unreadable inputs stop the commit. |
| `check-staged-adr` | Check the structure of staged architecture decision records and their numbers against the ADR numbering contract in the staged `.config/develop-tools.json`. |
| `inspect-adr` | Inspect all working-tree ADRs, including numbering, archives, the template and the README index. |
| `run-heavy-check` | Serialize heavy checks for the current account while preserving payload arguments and standard input. |
| `run-test-ramdisk` | Optionally run local macOS tests with RAM-backed scratch and fixture directories. |
| `check-tsrs` | Verify the pinned tsrs supply in a Bun install root. |
| `compare-tsrs` | Compare the normalized diagnostics of two pinned TypeScript compilers. |
| `develop-secrets` | Build development secret files from secret references or standard input without printing the values. |
| `release` | Advance the declared version files, fast-forward `main` and create a local tag. `release push` publishes them. |
| `check-release-version` | Before a push, check that the release tag matches the declared version files. |
| `archive-changelog` | Move older months of `CHANGELOG.md` out of the file and into Git history. |
| `evidence-figure` | Render comparison and topology diagrams from TOML, or check their committed SVG outputs. |

Run a binary with `--help` for its options.

## run-test-ramdisk

Preinstall the CLI before running tests. On macOS, call `run-test-ramdisk --supports-protocol 1` on the executable found on PATH with a one-second deadline. Use the same executable only if the query exits 0; it exits 1 when that build does not accept `--protocol 1`, and 2 when the value is not a positive integer. Run the existing SSD check once if the executable is missing, the query fails or times out, or the executable cannot start. `run-test-ramdisk --protocol-version` prints each accepted version on its own line; a caller that reads it treats the version as supported when any line equals it. Standard CI and Linux can call their existing check directly. The check does not need to fetch or install the tool.

```sh
run-test-ramdisk --protocol 1 --size-mib 1024 --repo example --check unit \
  --fixture input-data -- path/to/check-callback
```

Pass a capacity from 1 to 6144 MiB. The account's RAM volumes together hold at most 3/8 of physical memory and at most 4 volumes; a request whose total would exceed either, or exceed the memory free now, runs on SSD. A machine sets other limits with `testRamdiskMib` and `testRamdiskVolumes` (positive integers) in the same `~/.config/develop-tools/heavy-check-slot.json` that holds `nextestTestThreads`, declared per machine in the island's machine settings. Update `run-heavy-check` on that machine before adding them, since older versions reject unknown keys. Repository, check and fixture names use lowercase ASCII letters or digits with optional single hyphen separators, up to 32 bytes each. List each fixture name at most once. To use a shared heavy-check slot, run the wrapper inside the check that holds the slot.

The callback receives `DEVELOP_TEST_RAMDISK_MODE=ram` only after the volume is ready. In that mode, `DEVELOP_TEST_RAMDISK_SCRATCH` names the scratch directory and `DEVELOP_TEST_RAMDISK_FIXTURE_<NAME>` names each requested fixture directory. Convert fixture names to uppercase and replace hyphens with underscores in the environment variable suffix. The callback receives `DEVELOP_TEST_RAMDISK_MODE=ssd` with the RAM storage variables unset when the tool selects SSD. The wrapper preserves `TMPDIR`. Set it from the scratch directory only in the environment of tests that need it. Keep the normal temporary directory for build tools and use the existing fixture paths in SSD mode.

The tool runs the callback once, preserves its arguments and reports its exit status. Failed cleanup makes a successful callback exit nonzero and preserves an existing callback failure or interruption. On preparation failure the tool selects SSD when it can confirm no live disk was left behind. If it cannot confirm ownership or safe cleanup, it reports the failure and retains state for later inspection or recovery. A callback failure never triggers another invocation.

On SSD the callback is supervised as before: the terminal's foreground stays with the tool's job, so Ctrl-Z suspends the tool's job and the shell gets the terminal back, and processes the callback leaves in its process group keep running. On the RAM volume, which is detached after the callback, the callback takes the terminal's foreground, so Ctrl-C and Ctrl-Z reach it directly. A stopped callback would keep the volume, so a job-control stop, Ctrl-Z included, ends it with `callback_job_control_stop` (exit 146 for Ctrl-Z), and processes it leaves in its group are stopped before the volume is released.

Before each new RAM volume, the tool recovers reservations whose owner has exited. A reservation whose disk change or callback launch was cut short is held for 60 seconds after its last record update, then observed again: it is released once its recorded devices are gone, or after a normal, verified detach of its volume. A cancellation signal does not stop a disk change in progress; the change runs until the shortened cleanup deadline. Reservations from an earlier boot are released without touching any disk.

`run-test-ramdisk status` shows each RAM reservation of the account: its stage, whether its run and callback are still running, whether its disk is still present, what the next run will do with it, and why new runs would use SSD now. `--json` prints the same as one object with `"version": 1` and `"supported": true`. On Linux and other systems without RAM volumes it prints only `{"version":1,"supported":false,"reservations":[]}`; the other fields are absent. Status only reads: it takes no lock, writes nothing and does not wait for a running run. A record is replaced atomically, so status never reads half of one. An unreadable record or one from a newer build is listed as `"record": "unreadable"`; one last written before the last restart reads as `"standing": "other_boot"`, and the next run removes it.

Stages: `reserved`, `attaching`, `attached`, `creating_volume`, `volume_created`, `mounting`, `mounted`, `callback_starting`, `callback_running`, `releasing`. A run that finished or fell back to SSD has no entry. `next_run` is `keeps` (in use), `recovers_after_settling` (`settles_at` gives the Unix time), `recovers`, or `cannot_recover` (needs a person; the detail says what to check).

| Status exit | Meaning |
| --- | --- |
| 0 | Nothing is left over: no reservations, or only those of running runs. |
| 1 | Status could not be read. |
| 2 | Invalid arguments. |
| 3 | Leftovers exist, and the next run recovers every one of them. |
| 4 | A leftover needs a person: it is unreadable, cannot be bound to its run, or is a run directory without a record while a RAM image no live run records exists. |

Each diagnostic is one stderr line, `run-test-ramdisk: <code>: <detail>`. The code is stable; the detail is for people and may change.

| Code | Meaning | Next step |
| --- | --- | --- |
| `invalid_arguments` | An option or the callback is missing or invalid; the detail names the value. Exit 2. | Fix the call. |
| `signal_setup_failed` | Signal handlers could not be installed. Exit 1. | Report the detail. |
| `ci` | `CI` is set; the callback runs on SSD. | None. |
| `unsupported_platform` | Not macOS; the callback runs on SSD. | None. |
| `lock_busy` | Another run is preparing or releasing RAM storage; this one runs on SSD. | None. |
| `reservation_pending` | A reservation may still have a disk change in progress; new runs use SSD until it settles or is released. | Run `run-test-ramdisk status`. |
| `reservation_limit` | The host's RAM reservation count is reached; the callback runs on SSD. | Run `run-test-ramdisk status`. |
| `capacity_exceeded` | The request would exceed the host's RAM budget; the callback runs on SSD. | Request less, or wait for other runs. |
| `memory_pressure` | Physical memory or current free memory cannot hold the request; the callback runs on SSD. | None. |
| `prepare_failed` | Preparation failed and left nothing behind; the callback runs on SSD. | Report the detail if it repeats. |
| `prepare_state_unknown` | Preparation failed and may have left a disk change behind. The callback did not run. Exit 1. | Run `run-test-ramdisk status`; later runs recover it. |
| `callback_start_failed` | The callback could not be started. Exit 127. | Check the command. |
| `callback_record_failed` | The callback's start could not be recorded, so it did not run. Exit 1. | Report the detail. |
| `callback_failed` | Supervising the callback failed. | Report the detail. |
| `callback_job_control_stop` | A callback on the RAM volume stopped on SIGTSTP (Ctrl-Z), SIGTTIN or SIGTTOU and was ended, so the volume can be released. Exit 128 plus that signal. | A RAM run cannot be suspended: run it again, or interrupt it with Ctrl-C instead. Otherwise, do not read the terminal from a background job. |
| `cleanup_deferred` | The volume could not be released after the callback; a later run releases it. | Run `run-test-ramdisk status`. |
| `reservation_retained` | A reservation left by an exited run could not be released yet. | Run `run-test-ramdisk status`. |
| `reservation_recovered` | A reservation left by an exited run was released. | None. |
| `reservation_unreadable` | A reservation record could not be read (corrupt, or a newer format). It is counted as 6144 MiB in use and never touched. | Update the tool. A record last written before the last restart is removed by the next run, since no RAM volume survives a restart. |
| `recovery_failed` | Recovering one reservation failed; the others continue. | Run `run-test-ramdisk status`. |

Set `DEVELOP_TEST_RAMDISK_TIMING` to a regular file outside the RAM disk to append one line per measured stage: `run-test-ramdisk: timing: run=<repo>-<check>-<pid> stage=<stage> ms=<milliseconds>`. The line shape is stable; stage names are not, and new stages may appear. Runs that share the file are told apart by `run`.

## Generate and check evidence figures

Run `evidence-figure <input.toml> <output.svg>` for a single SVG. Use `kind = "hub"` for a center, store, connection and two to four nodes. Use `kind = "nested"` for an outer role, a container and one to three children with a member and hook.

For every kind except `layout`, `mode = "light-dark"` in `[theme]` selects pair output; a comparison draws its dark colors from the same dark palette as the topologies. A top-level `locale = "ja"` (default) or `"en"` sets the language of the fixed labels such as "Before" and "After"; text you write in the TOML is never translated. Run `evidence-figure render-pair <input.toml>` to write `<stem>-light.svg` and `<stem>-dark.svg` beside the input.

Every kind draws from named roles: colors such as `paper`, `ink`, `accent` and `worse`, plus `font`, `frame_radius`, `panel_radius`, `box_radius` and `line_width`. Set them once in the `[theme]` of `.config/evidence-figure.toml` at the repository root, or in a figure's `[theme]`, which wins. `[theme.dark]` sets dark outputs. An unknown role fails and lists the valid ones. <!-- path-ok: 利用する repo の path -->

Run `evidence-figure check-dir <directory>` to compare committed outputs byte for byte without writing. The directory can mix single SVGs and theme pairs. Missing, stale, unclaimed, or conflicting outputs fail the check. Changing the repository style makes affected figures stale. Install the pinned CLI before entering an offline build or check.

## Compare TypeScript diagnostics

After a frozen Bun install, run `./resolve ci check-tsrs <install-root>` from the repository root. The binary checks the manifest and lockfile against its embedded pin and confirms the installed native compiler starts with the expected version.

Run both compilers on the same prepared inputs. Use the same project, working directory and checking options, including `--noEmit --pretty false`. Supply absolute paths to the fixed compilers, and use compatibility mode for tsrs. When the project uses incremental checking, give each compiler its own build-info file.

```sh
./resolve ci compare-tsrs --repo-root "$PWD" --cwd packages/<name> \
  --expect clean --timeout-ms 30000 \
  --tsc "$TSC_BIN" -p tsconfig.json --noEmit --pretty false \
  --tsrs "$TSRS_BIN" -p tsconfig.json --noEmit --pretty false --fast false
```

Use `--expect diagnostics` for a negative fixture. Both compilers must then exit with a recognized diagnostic status and produce a nonempty, matching set. `clean` requires exit 0 and no diagnostics from either compiler. JSON records both raw exit statuses, signals, failure reasons and the diagnostics missing from or added by tsrs. File diagnostics compare code, repository-relative path and one-based line. Global diagnostics have their own tag. Execution failures, unparseable output and known setup errors fail the comparison.

## Inspect all ADRs

Run `./resolve ci inspect-adr` from the repository root. Declare at least one ADR numbering field (`adrMigratedThrough`, `adrReservedNumbers` or `adrSanitizedNumbers`) in `.config/develop-tools.json`. The command uses this current manifest contract; it does not read the retired `docs/adr/adr-contract.json`. The command reads the working tree, including unstaged and untracked ADRs; it does not require a Git index. Keep the template baseline at `scripts/develop-tools/adr-template.md` and the local template at `docs/adr/adr-template.md`. The baseline is a Markdown document and must remain available when replacing older scripts with this binary. <!-- path-ok: 利用する repo の path -->

The command reports template drift, missing README entries, duplicate or missing numbers, reserved-number reuse and invalid legacy or sanitized archive hashes. It writes no files. Exit codes are `0` for no findings, `1` for documentation violations and `2` for argument or input-reading failures. Use `check-staged-adr` for staged changes; that command does not check whole-tree template drift.

## Version files

`release` and `check-release-version` read the version files declared under `release.versionFiles` in `.config/develop-tools.json`. Each entry has a `path` relative to the repository root and a `kind`:

```json
{
  "release": {
    "versionFiles": [
      { "path": "Cargo.toml", "kind": "cargo-workspace" },
      { "path": "Cargo.lock", "kind": "cargo-lock" }
    ]
  }
}
```

| `kind` | Version field |
|---|---|
| `package-json` | `version` in `package.json` |
| `cargo-workspace` | `[workspace.package] version` in `Cargo.toml` |
| `cargo-package` | `[package] version` in `Cargo.toml` |
| `cargo-lock` | The `version` of the declared Cargo packages in `Cargo.lock` |
| `toml-root` | The top-level `version` in a TOML file |

All declared files must hold the same version. Set `release.changelogStamp` to `true` to stamp the root `CHANGELOG.md` in the version commit. With this declaration, use `- **Title（YYYY-MM-DD/⏳）**: Summary` for unreleased entries; `release` replaces `/⏳` with `/[vX.Y.Z](https://github.com/owner/repo/releases/tag/vX.Y.Z)`. Historical tags without a GitHub Release use `/vX.Y.Z` without a link. Repositories without this declaration keep `- **Title（YYYY-MM-DD）**: Summary`.

### English changelogs for public repositories

After pinning a CLI version that supports this format, set `release.changelogStamp` to `true` and `release.changelogFormat` to `"keep-a-changelog"`. If you declare `release.notes`, set `language` to `"en"`. Use the Rust version of `check-staged-docs` for this format.

```markdown
# Changelog

## [Unreleased]

### Added

- Scaffold the workspace.
```

Write changes under Added, Changed, Deprecated, Removed, Fixed, or Security. Use inline Markdown links. Link reference definitions outside code fences are rejected. On release, the CLI moves the pending entries under a new `## [X.Y.Z] - YYYY-MM-DD` heading and leaves `[Unreleased]` empty. The date is taken in UTC at the start of the release. Both `changelog-additions` and `changelog-section` use the same version section, including when selected as an AI fallback. Use the regular release command for the first release; `--first-release-base` is reserved for monthly changelogs. The monthly formats continue to apply when `release.changelogFormat` is omitted.

### Generate changelog entries from commit subjects

Set `release.changelog` to `"git-log"` to make commit subjects the source of release entries. Use `release.changelogStamp: false` (or omit it), and leave `release.changelogFormat` unset. Candidates can then leave `CHANGELOG.md` alone. The `release` command gathers subjects from the preceding release tag to the commit being released and writes a dated subsection in the version commit. A repository without tags uses the full reachable history. Use a complete clone. Each subject becomes one item with its full commit ID and the UTC release date. Existing entries are kept, including previously stamped monthly entries. The generated subsection follows the existing monthly sort rules.

`release-notes <tag>` and `release-notes render` against the prepared version commit read the generated subsection. The optional `release.notes` declaration still controls language and AI use for subsequent releases. With no declaration, notes use deterministic output. Leave the existing manifest unchanged to keep hand-written changelog behavior.

## Release notes

`release.changelogStamp: true` と `release.notes` の `changelog-additions`（または AI の fallback に同じ抽出）を宣言し、tag がまだない月次 CHANGELOG の最初の Release は `release <bump> --first-release-base <完全なOID> [--no-ai]` を使います。基点は完全な commit OID（HEAD の祖先）か tree OID で指定します。全現存項目を初回に含める場合は、対象 repo で `git hash-object -w -t tree --stdin </dev/null` が返す空 tree OID を明示します。実行前に基点から HEAD への CHANGELOG 全文 diff と、月次節の全 `/⏳` 項目が同じ順・同じ内容で一致することを確かめます。基点の欠落・短縮・不一致、空本文では版 file、commit、tag を作りません。本文は版刻印済みの項目を注釈付き tag に入れ、初回は推論しません。初回専用の指定なので、既存 tag がある repo では拒否します。通常の前 tag がある Release と版の節を使う初回 Release は従来どおりです。

`release-notes <vX.Y.Z> [--repo owner/name]` は前 tag から指定 tag までの月別追記を決定論で抽出します。月別追記の読み取りは終点 commit の刻印宣言に従い、LLM は使いません。旧刻印 `（…、vX.Y.Z で prod 反映）` の他版項目は非宣言 repo で除外します。宣言 repo は括弧内の新版だけを受けます。旧刻印と短い刻印が重なる曖昧な題は構造エラーになります。成功は本文を stdout に出して exit 0、tag・repo・履歴・宣言・抽出の不備は exit 1 です。

### 本文だけの生成

```text
release-notes render --from <vX.Y.Z> --to <full-commit-SHA> --tag <vA.B.C> [--repo owner/name] [--no-ai]
```

help は `release-notes --help` で表示します。`release-notes render --help` は文法エラー（exit 1）です。

`--from` は既存 release tag、`--to` は repository の object format に合う完全な commit SHA、`--tag` は予定の v<semver> です。from は to の祖先で別 commit、予定 tag は from と別名にします。予定 tag は未作成でも構いません。未知・重複・値欠落の option、余計な位置引数は拒否します。repo を省略すると origin から解決し、fetch や GitHub API は呼びません。clean/branch/TTY は不要で detached worktree でも使えます。

終点 commit の `CHANGELOG.md` と `.config/develop-tools.json` の `release.notes` を読み、dirty な作業 tree や後続 HEAD の内容は使いません。宣言の欠落・不正、旧 `.develop-tools.json` のみ、両 path の併存は失敗です。初回 release は扱いません。明示範囲の中間 tag は許すため、適切な前 tag の選択は呼出側の責務です。

| 結果 | stdout | 終了 code | stderr の終端 JSON / 記録 |
|---|---|---|---|
| AI 成功 | 検証済み Markdown（末尾 LF） | 0 | `{"source":"ai","reason_code":null,"dictionary_missing":false}`。`dictionary_missing` boolean は常に入り、private 辞書欠落時は `true`、それ以外は `false`。usage 台帳は送信 request ごとに1行 |
| 決定論の宣言 / `--no-ai` | 抽出本文 | 0 | 決定論宣言は `source:"changelog"`、ai 宣言の `--no-ai` は `source:"no_ai"`。`reason_code:null`、API/op 不使用 |
| 設定・費用・通信・出力・usage の失敗 | 同じ抽出からの fallback 本文 | 0 | `source:"fallback"` と既存 `reason_code`。fallback JSONL へ追記し、再推論しない |
| 文法・from/to・宣言・CHANGELOG の構造不備 | 空 | 1 | `source:"error"` と安定した `reason_code`。秘密を除いた説明。API 不使用 |
| fallback 理由の保存失敗 | fallback 本文 | 0 | 同じ fallback 診断に `recording_warning:"fallback_reason_unrecorded"` を追加 |

stdout は全検証と必須 usage 記録後の本文だけ、stderr の最後の1行は JSON です。人向け警告はその前に出ることがあります。本文・key・prompt・API 生応答は stderr に出しません。出力先への書込み失敗は exit 1 / `stdout_failed` です。

副作用は、許可された API の最大1回の送信、設定された usage 台帳と Git common dir の `release-notes-fallback.jsonl` への追記に限ります。版 file・CHANGELOG・index・commit・branch・tag・remote・GitHub Release・prod は変更しません。fallback JSONL の各行は `timestamp_unix_seconds`、`tag`、`reason_code` の既存3欄だけです。fallback 理由と課金 usage は別記録であり、本文生成は Release 公開や prod 成功を示しません。

呼び出し元への引渡し例（記号は確認済みの値で置換する argv 配列）:

```text
["release-notes", "render", "--from", "<確認済み前tag>", "--to", "<版commitの完全SHA>", "--tag", "<予定tag>", "--repo", "owner/repo"]
```

版 commit 作成後・tag 作成前に shell 補間せず起動し、stdout/stderr/code を別々に捕捉します。exit 1・起動不可・timeout・本文や終端 JSON の不備では、呼び出し元は tag 作成前に停止し、独自の抽出へ戻しません。AI の失敗（設定・費用・通信・出力）では render 自身が fallback 本文を exit 0 で返すため、呼び出し元はその本文をそのまま使います。CLI の0だけでAI成功とは判定せず、既知 source/code の組と本文を検証します。採用本文は版SHAに結び付けて保存・再利用し、再開時に `--no-ai` の再実行や再推論はしません。tag公開とprod操作のgateは呼び出し元が保持します。

### 宣言と既存 release

`release.notes` は既存 `release` では注釈 tag に本文を書く方式も選択します。宣言なしでは lightweight tag と従来の抽出を維持します。`render` では宣言が必須です。

```json
{"release":{"notes":{"mode":"ai","fallback":"changelog-additions","language":"ja","audience":"private"}}}
```

| 欄 | 値 | 既定 |
|---|---|---|
| `mode` | `changelog-additions`（月別追記）、`changelog-section`（対象版の日付付き節）、`ai` | 必須 |
| `fallback` | `changelog-additions` / `changelog-section` | ai のとき必須 |
| `audience` | `private` / `public`（強い出力検査） | ai のとき必須、既定なし |
| `language` | `ja` / `en` | `ja` |

AI は日付・SHA・URL・刻印メタデータを scrub し、番号付き入力で1回だけ送信します。Release 本文の commit link は AI 出力の URL ではなく、Git で確認した入力項目の番号から付けます。commit link として扱うのは先頭の成果行の末尾の link だけで、項目の途中や継続行の commit への link は通常の参照です。`release <bump> --no-ai` も推論を抑止します。fallback 理由は `key_missing`、`config_invalid`、`dictionary_missing`、`input_rejected`、`budget_exceeded`、`api_timeout`、`api_failed`、`response_rejected`、`output_rejected:<position>.<kind>`、`usage_unrecorded`、`unknown_purpose` です。既存 `release` は tag 作成後に本文と出所を表示します。`release push` 前に確認してください。本文を変えるときは `git tag -f -a <tag> <commit>` で注釈 tag を作り直します。既存 tag の変更は人の承認と運用規約に従ってください。`language:ja/en` で推論の指示言語を切り替え、JSON 出力と検証の契約は共通です。fallback JSONL は clone 内の linked worktree で共有され、push されません。記録行は tag 作成の証明にはなりません。初回 release・changelog・`--no-ai`・AI 成功では fallback 行を追記しません。ログは `cat "$(git rev-parse --path-format=absolute --git-common-dir)/release-notes-fallback.jsonl"` で読めます。

通常の `release` が検証済みの AI 本文を使って注釈 tag を作成した直後、Git common dir（`git rev-parse --path-format=absolute --git-common-dir`）の `release-notes-success.jsonl` に 1 行追記します。欄は記録時刻（UTC Unix 秒）の `timestamp_unix_seconds`、`tag`、注釈付き tag object の OID を示す `tag_object_oid` の 3 つです。記録できない場合は `release_notes_success_unrecorded` を警告し、作成済みの tag を保持して release を続行します。

### Environment settings

The API key reference, the forbidden terms and the internal names are not stored in this package or in the repository declaration. `release` and `release-notes render` read them from `~/.config/develop-tools/llm.json` in the user's environment; keep the file readable only by the user.

| Field | Meaning |
|---|---|
| `anthropic_api_key_ref` | 1Password secret reference (`op://…`) of the Anthropic API key. It is read with the 1Password service account token from `OP_SERVICE_ACCOUNT_TOKEN` or `~/.config/op/service-account.token` |
| `forbidden_terms` | Terms that must not appear in the summary |
| `internal_names` | Internal names that must not appear in the summary. Checked with `audience: "public"` |
| `usage_ledger` | Absolute path of the JSON Lines file that receives one usage row per request |

Without the file, `release` does not send the request (`key_missing`; `dictionary_missing` with `audience: "public"`). Without `anthropic_api_key_ref`, it does not send the request either (`key_missing` for both audiences). Without `usage_ledger`, it does not send the request either (`usage_unrecorded`). With `audience: "public"`, both `forbidden_terms` and `internal_names` are required (`dictionary_missing`). With `audience: "private"` and no `forbidden_terms`, the request is still sent and the source line shows `AI の要約（dictionary_missing）`. `release check` reports which fields are present in a repository that declares `mode: "ai"`.

### Release workflow

A Release workflow uses the annotation as the body when the tag object is an annotated tag with a non-empty annotation. For a lightweight tag or an empty annotation it uses the output of `release-notes <tag>`. Decide by the object type (`git cat-file -t refs/tags/<tag>`), not by `%(contents)`, which returns the commit message for a lightweight tag.

This repository does not use `release`: its tag is created by the publishing step and the Release body is the matching `CHANGELOG.md` section (`scripts/release-notes.sh`).

## Versioning

The Release version follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html) within 0.x: a patch release for changes callers can adopt without adjustment, including new features, and a minor release when callers must adjust. A major release comes only after an explicit stability declaration. Each Release body is the matching section of [`CHANGELOG.md`](./CHANGELOG.md).

## Development

Each binary belongs to one crate under [`crates/`](./crates/), and every crate is a member of the workspace in this directory. Run the tests from this directory with [cargo-nextest](https://nexte.st/), which runs each test in its own process. Tests that supervise child processes rely on that: under plain `cargo test` they share one process, reap each other's children and can stop the test process itself. The tests need [Bun](https://bun.sh) (the version in [`.bun-version`](./.bun-version)) on `PATH`: one test reads a generated `.env` back with Bun's own dotenv parser and fails when `bun` is missing.

```sh
cargo nextest run --locked --workspace
cargo test --locked --doc
sh tests/release-tag.sh
sh tests/release-notes.sh
sh tests/release-contracts.sh
TEST_SHELL="$(command -v bash)" bash tests/resolve.sh
```

## ci-change-scope

Pass Git's pre-push ref updates on standard input to `ci-change-scope --pre-push`.
A single fast-forward update of an existing integration branch can skip heavy tests
when every changed path in the pushed commits is a regular `.md` file outside
`tests/` and `fixtures/` directories. The command exits 0 when the hook can skip
and 1 when it should run its full checks. Hosted CI keeps its own scope rules.

Use `rg` to check whether tests read Markdown files from other directories.
If those tests should run before push, add a pre-commit job that runs only the
relevant tests.

## run-heavy-check

`run-heavy-check [--executor-context=headless-sandbox] [--] <command...>` は argv を
shell 文字列へ変換せず実行する。wrapper は command の直前の `--` を一つだけ消費し、
stdin（binary / push refs / TTY）と payload の stdout をそのまま渡す。
binary の `--help` / `--version` は取得・状態作成を行わない。
`run-heavy-check status [--json]` は OS アカウントの構成枠数、既存の lock で確認した実行中の検査と待ち件数、先頭の待ち時間を表示する。ticket の登録、枠の専有、状態ファイルの作成は行わない。
JSON のキーは `slots`、`running`（各 `repo`・`command`・`elapsedMs`）、`waiting`、`headWaitMs`。既存ログに手掛かりが無い値は `null`。アカウント状態を読めない場合は exit 75、引数が不正な場合は exit 2。検査コマンド名が status の場合は従来どおり `run-heavy-check -- status` で渡せる。
公開 Release の台帳に収録し、既存 resolver で次のように呼び出す。

```sh
./resolve ci run-heavy-check -- cargo test -p my-crate
```

resolver は `--` を含む argv・stdin・終了値を透過する。上例の `--` は
run-heavy-check が一つだけ消費する。resolver 自体は固定版の取得・digest 検証を行うため、
未公開版・digest 不一致・binary 欠落では payload を起動しない。
`heavy-check-harness` は test 専用 example であり、Release artifact には含めない。
この登録に伴う利用側 pin の版・hash 更新は別段で行う。

通常は OS account home の安全な状態で FIFO 取得する。HOME の差替えだけでは取得を省略しない。
account root の EROFS/EACCES/EPERM による fallback は、安全性の確認後に別の安全な HOME だけで行う。
`--executor-context=headless-sandbox` は明示された executor の HOME に独立枠を作り、
account root が書込可能でも host 共通保護とは数えない。`GITHUB_ACTIONS=true` は取得せず raw code を返す。
ローカルの子に渡す `CARGO_BUILD_JOBS`、`NEXTEST_TEST_THREADS`、`DEVELOP_TEST_WORKERS` は、変数ごとに呼び出し元の値、機の設定、既定の `8` の順で決める。通常のホスト実行では OS アカウントの `~/.config/develop-tools/heavy-check-slot.json` を読み、`CARGO_BUILD_JOBS` に `cargoBuildJobs`、残りの2変数に `nextestTestThreads` を使う。呼び出し元の `NEXTEST_TEST_THREADS` の指定は `DEVELOP_TEST_WORKERS` に影響しない。設定値は正整数。

```json
{"slots": 1, "cargoBuildJobs": 6, "nextestTestThreads": 4}
```

ホストの FIFO の先頭は、枠を取るたびに同じファイルを読み直す。増枠は待機中の ticket にも反映され、子には取得時の並列数を渡す。縮小で範囲外になった枠は終了まで保持でき、新規は既存の保持数が新しい上限を下回ったときだけ上限内の枠を取る。登録後の不正・読取不能は最後に読めた有効値を保ち、ファイルが無ければ既定を使う。登録時に不正な設定は拒否する。

旧版の `run-heavy-check` は追加キーを拒否するため、機の設定を編集する前に、その機で使う固定版も含めて対応版へ更新する。
ローカルの隔離・枠なしの実行でも、未指定の値には `8` を渡す。
`GITHUB_ACTIONS=true` の場合、並列数の環境変数は呼び出し元の値をそのまま引き継ぐ。
`CARGO_BUILD_JOBS` と `NEXTEST_TEST_THREADS` は、それぞれ repo の Cargo 設定と nextest の profile の値より優先される。
Cargo の `--jobs` や nextest の `--test-threads` など、コマンドに指定した引数はそのまま渡す。
`DEVELOP_TEST_WORKERS` は、1 つの検査が同時に走らせてよい試験のプロセスの合計を表す。試験を複数の shard に分ける呼び出し元も、同時に実行する試験プロセスの合計をこの値に収める。

local の payload 75 は 1 に写し、signal は 128+signal とする。状態を用意できないときは
`warning: ...; running without a slot` を出して従来の枠なし実行に進む。
この場合は継承の印の有無に関係なく、結果を `state-unavailable` と記録する。

安全な状態を用意できるホストで、正規の保持中 slot FD を検証できた場合は、元の枠を使う。
stderr に `run-heavy-check: reused inherited slot` を出し、`acquired` に `reused: true` を記録する。
継承の印があり FD を検証できなければ、理由を stderr に出して FIFO 登録前に exit 75 を返す。
枠内で起動した tmux やエージェントの窓などの常駐プロセスは `DEVELOP_HEAVY_CHECK_SLOT_FD` を引き継ぎ、枠の解放後は配下の `run-heavy-check` が exit 75 で拒否される。常駐プロセスを起動するときはこの変数を外す。

stderr に `queued ticket=N`、待機中30秒ごとの `still waiting after Ns; head ticket=N`、
`acquired after Ns`、`completed after Ns; exit=N`、または
`lock unavailable after Ns; tests not run` を表示する。取得後は待機 heartbeat を止める。
heartbeat は外側の deadline を延長しない。

計測は任意の `DEVELOP_HEAVY_CHECK_EVENT_FD`（3以上の明示 FD）に JSON Lines を渡す。
caller はこの open description を計測専用にし、wrapper は nonblocking にして payload へ継承しない。
`event` は `queued/acquired/completed/unavailable`、時間は `lockWaitMs/checkMs`、
終了は `rawExit/rawSignal/result/executed`、範囲は `isolated/context` で表す。
`context` は `host/ci/headless-sandbox/write-denial-fallback/state-unavailable`。
正常な exit 130 を signal 2 と推定しない。argv・環境値・接続情報は出力しない。
閉鎖・満杯・無効な計測 FD は best effort で捨て、検査の終了値と deadline を変えない。
ホストの `~/.cache/develop-tools/heavy-check/wait.jsonl` には、従来の `acquired` と
検査終了時の `completed` を追記する。集計では `event` で抽出し、両行は `runId` で照合できる。
旧版の取得行には `runId` がない。入口は Git リポジトリ名（不明なら `null`）と固定のコマンド分類。
引数・環境値・URL は記録しない。完了には `context`、`checkMs`、`result`、`isolated`、`reused` が入る。
ホストの枠の占有を数えるときは `reused: true` を除く。隔離実行のログは隔離 HOME の中に置く。
現行ファイルは 4 MiB を目安に `wait.jsonl.1` へ回し、直前の世代まで残す。

standalone は専用 group を監督し、helper が slot FD を閉じても監督対象 group の子孫がすべて終了するまで枠を保持する。
監督は group の停止確認後に枠を解放する。group を抜けたプロセスが FD を持っていても解放を待たせない。
解放前に監督だけが SIGKILL された場合は、継承 FD を持つプロセスがすべて終わるまで枠が残る。
取り消し時に nextest が別 group で動かす試験が 5 秒の猶予（`SIGNAL_GRACE`）で止まらなければ、次の検査と重なりうる。
有効な継承 slot では再入ticketを作らず、正規の外側 supervisor の control handshake でも起動できる。
外側監督方式の最終 group 停止・cleanup はその supervisor の責務とする。
通常終了・INT/TERM/HUP の終了経路で foreground を復元する。SIGTSTP/SIGTTIN の検知、
監督側との連動停止、停止/再開時の foreground 復元・再移譲は保証しない。
停止中の ticket/slot は死亡回収せず保持し、外側 deadline が無ければ人が resume/cancel する。
Mac の端末・peer PID 契約は platform gate に残る。未接続の入口を保護済みとは扱わない。

## License

[MIT](./LICENSE)


## File naming checks

Run `develop-tools file-name check --staged` in pre-commit and `develop-tools file-name check --tracked` in an existing CI job. Add `--report --json` during migration to obtain a count and repository-relative paths without failing on naming violations. The JSON also reports the number of examined paths excluded by each declared directory, including zero. Nested declarations each count all their descendants. Git and configuration errors still exit with status 2. The staged and tracked modes read names and configuration from the same Git index. After editing `fileNames`, stage `.config/develop-tools.json` before running the check, even with `--tracked`. A pre-commit hook invoked by `git commit --only` uses the temporary index that Git passes in `GIT_INDEX_FILE`. The CLI accepts that index only when it resolves to a regular file under the current worktree’s Git directory.

Use `develop-tools file-name check --range BASE HEAD` to check paths added, modified, or renamed between two Git trees. It reads configuration from HEAD and excludes deleted paths and submodules. An all-zero BASE of the Git object ID length compares HEAD with an empty tree. Other unresolved revisions fail with exit code 2. The `--report` and `--json` options also work in range mode. Add `--new-names-only` to either `--staged` or `--range` to check newly added paths, including rename and copy destinations. This option ignores content and file-type changes at an existing path. The managed `ci.fileNameCheck: "changed"` hook and CI step both use it.

A repository may set `fileNames.enabledRules` to the rule IDs it has adopted and `fileNames.excludedDirectories` to repository-relative directories containing generated or externally imported files. Directory exclusions apply to every checked extension. The common rules are bundled from the public CLI workspace’s `config/file-name-rules.json`. In the repository that publishes the naming rules document, `develop-tools file-name docs --render` prints the generated rules block, and `develop-tools file-name docs --check` detects edits to it.

With CLI 0.6.33 or later, set `"versionedMarkdownDirectories": ["docs/releases"]` inside `fileNames` to allow names such as `docs/releases/1.2.3.md`. The exception applies to direct children with exactly three nonempty groups of ASCII digits separated by dots and a lowercase `.md` extension. The directory paths are relative to the repository root, and the checker reads the declaration from the Git index. <!-- path-ok: 利用する repo の path -->
