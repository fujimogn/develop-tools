//! push 前の版数 guard（lefthook から走る）。
//!
//! 宣言した版 file を常に照合し、tag があれば tag と main への包含を照合する。
//! `--pre-push` では stdin の送る tag ごとに、その tag の commit の版 file と main への包含も照合する。

use std::fs::{OpenOptions, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use develop_release::{
    PushedTag, current_repo_root, pushed_release_tags,
    version_files::{TagSource, VersionFiles},
};
use develop_tools_core::{CI_DEVELOP_BRANCH, RELEASE_BRANCH, cli_help::Help};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        let release = RELEASE_BRANCH;
        let detail = format!(
            "宣言した全 file の版を常に照合します。release.versionFiles を宣言していない repo では作業木の照合を飛ばし、理由を stderr に出します（宣言が壊れているときは失敗します）。--pre-push で版の宣言が無いときと検査が失敗したときに、完走の手順を案内します。HEAD に release.tagPrefix の規則に合う版 tag がある場合だけ tag と {release} への包含を確認します。--pre-push では Git pre-push の stdin を読み、送り先 refs/tags/ の名前を送信 object の commit の規則で判定し、対象の tag と同じ commit の版 file、その commit の {release} への包含を照合します（削除と tag 以外の行は先に読み飛ばします）。prefix 省略は旧規則を保ち、明示不正は拒否します。repo の外では soft-skip します。"
        );
        let exit = format!(
            "0 = release でない / 一致 / repo 外・版の宣言なしの soft-skip、1 = git の失敗、tag・版数の不一致、{release} 外の tag、設定の読み取りエラー、またはまとめ出荷の照合・受理証の発行失敗"
        );
        let help = Help::new(
            "check-release-version [--pre-push] [--help]",
            "check-release-version — push 前に release tag と declared version files の整合性を検査します。",
            &detail,
            "なし。git tag、.config/develop-tools.json（移行中は旧 .develop-tools.json）、release.versionFiles の file を読み取ります。--pre-push では stdin と tag の commit の同じ file を読み取ります。まとめ出荷では照合後に指定された受理証を排他的に作成します。",
        )
        .exit(&exit)
        .examples(&["check-release-version", "check-release-version --pre-push < <pre-push stdin>"]);
        print!("{}", help.render());
        return;
    }
    let pre_push = args.iter().any(|arg| arg == "--pre-push");
    let batch = pre_push
        && std::env::vars_os().any(|(key, _)| {
            key.as_encoded_bytes()
                .starts_with(b"AGENT_ROOM_SHIP_BATCH_")
        });

    let root = match current_repo_root() {
        Ok(Some(root)) => root,
        Ok(None) if batch => fail("batch_repo_missing: 出荷対象の Git worktree を指定してください"),
        Ok(None) => return,
        Err(err) => fail(&err),
    };
    // 版を持たない repo は作業木の照合を飛ばす。送る tag の照合は宣言の有無にかかわらず行う。
    let head_versions = if VersionFiles::undeclared(&root) {
        if batch {
            fail("batch_version_files_missing: release.versionFiles を宣言してください");
        }
        eprintln!(
            "check-release-version: release.versionFiles の宣言が無いため版の照合を飛ばします"
        );
        None
    } else {
        Some(check_head(&root))
    };
    if pre_push {
        let mut input = String::new();
        if let Err(err) = std::io::stdin().read_to_string(&mut input) {
            fail(&format!("stdin を読めません: {err}"));
        }
        for pushed in pushed_release_tags(&input) {
            check_pushed(&root, &pushed, head_versions.as_ref());
        }
        if batch {
            issue_batch_acceptance(&input).unwrap_or_else(|err| fail(&err));
        } else if head_versions.is_none() {
            closeout_hint();
        }
    }
}

/// Git が実際に送る一 ref を照合し、版検査を通った呼び出しだけに受理証を発行する。
fn issue_batch_acceptance(input: &str) -> Result<(), String> {
    let required = |key| {
        std::env::var(key)
            .ok()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("batch_env_missing: {key} を指定してください"))
    };
    let head = required("AGENT_ROOM_SHIP_HEAD_SHA")?;
    let target = required("AGENT_ROOM_SHIP_BATCH_TARGET_REF")?;
    let base = required("AGENT_ROOM_SHIP_BASE_SHA")?;
    let digest = required("AGENT_ROOM_SHIP_BATCH_CHECK_DIGEST")?;
    let acceptance = std::env::var_os("AGENT_ROOM_SHIP_BATCH_CHECK_ACCEPTANCE")
        .ok_or("batch_env_missing: AGENT_ROOM_SHIP_BATCH_CHECK_ACCEPTANCE を指定してください")?;

    let mut rows = input.lines();
    let fields: Vec<_> = rows.next().unwrap_or_default().split(' ').collect();
    let valid_ref = matches!(fields.as_slice(), [local, actual_head, actual_target, actual_base]
        if !local.is_empty()
            && !local.bytes().any(|b| b.is_ascii_whitespace())
            && *actual_head == head && *actual_target == target && *actual_base == base);
    let full_oid = |oid: &str| {
        matches!(oid.len(), 40 | 64)
            && oid.bytes().all(is_lower_hex)
            && oid.bytes().any(|byte| byte != b'0')
    };
    if !valid_ref
        || rows.next().is_some()
        || target.strip_prefix("refs/heads/") != Some(CI_DEVELOP_BRANCH)
        || !full_oid(&head)
        || !full_oid(&base)
        || head.len() != base.len()
    {
        return Err("batch_ref_mismatch: Git の更新行と固定した develop の head・base・ref を照合してください".into());
    }
    if digest.len() != 64 || !digest.bytes().all(is_lower_hex) {
        return Err("batch_digest_invalid: 検査 digest に小文字16進64桁を指定してください".into());
    }
    let path = Path::new(&acceptance);
    if !path.is_absolute() || path.file_name().is_none_or(|name| name != "accepted") {
        return Err("batch_acceptance_path_invalid: 専用ディレクトリ内の accepted の絶対パスを指定してください".into());
    }

    let write = || -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(format!("{digest}\n").as_bytes())?;
        file.sync_all()
    };
    write().map_err(|error| {
        format!("batch_acceptance_write_failed: 未使用の受理証パスを確認してください: {error}")
    })
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
}

fn fail(message: &str) -> ! {
    eprintln!("check-release-version: {message}");
    stop();
}

fn fail_tag(err: &str) -> ! {
    eprintln!("check-release-version: {err}");
    eprintln!(
        "  tag の食い違いは `release <patch | minor | major | x.y.z>` で打ち直してください。"
    );
    stop();
}

fn stop() -> ! {
    closeout_hint();
    std::process::exit(1);
}

fn closeout_hint() {
    eprintln!("check-release-version: 完走の手順は shimekukuri skill を参照してください。");
}

/// 作業木の版 file を照合し、HEAD の tag があれば tag と main への包含も照合する。
fn check_head(root: &Path) -> VersionFiles {
    let out = match develop_tools_core::git(root)
        .args(["tag", "--points-at", "HEAD"])
        .output()
    {
        Ok(out) => out,
        Err(err) => fail(&format!("git tag を起動できません: {err}")),
    };
    if !out.status.success() {
        fail(&format!(
            "git tag --points-at HEAD に失敗しました: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let tags: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect();

    let versions = VersionFiles::load(root).unwrap_or_else(|err| fail(&err));
    match versions.check_tags(&tags) {
        Ok(None) => {}
        Ok(Some(version)) => {
            let tag = versions.tag(version);
            require_in_main(root, "HEAD", &tag);
            println!("check-release-version: OK ({tag})");
        }
        Err(err) => fail_tag(&err),
    }
    versions
}

/// 送る tag の commit の版 file を読み、tag との一致と main への包含を照合する。
fn check_pushed(root: &Path, pushed: &PushedTag, head_versions: Option<&VersionFiles>) {
    let out = match develop_tools_core::git(root)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{}^{{commit}}", pushed.object),
        ])
        .output()
    {
        Ok(out) => out,
        Err(err) => fail(&format!("git rev-parse を起動できません: {err}")),
    };
    if !out.status.success() {
        // commit の無い ref だけ、旧規則と検証済み作業木の規則で非版 tag を分類する。
        let version_name = develop_tools_core::release_tag::TagPrefix::default()
            .parse(&pushed.tag)
            .is_some()
            || head_versions.is_some_and(|versions| versions.parse_tag(&pushed.tag).is_some());
        if !version_name {
            let kind = develop_tools_core::git(root)
                .args(["cat-file", "-t", &format!("{}^{{}}", pushed.object)])
                .output()
                .unwrap_or_else(|error| fail(&format!("git cat-file を起動できません: {error}")));
            if kind.status.success()
                && matches!(
                    String::from_utf8_lossy(&kind.stdout).trim(),
                    "blob" | "tree"
                )
            {
                return;
            }
        }
        fail(&format!(
            "{} の commit を解決できません; {}",
            pushed.tag,
            develop_tools_core::process::ChildFailure::from_output(&out)
        ));
    }
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let source = TagSource::at(root, &commit)
        .unwrap_or_else(|err| fail(&format!("{} ({commit}): {err}", pushed.tag)));
    if source.parse_tag(&pushed.tag).is_none() {
        return;
    }
    let versions = source
        .versions()
        .unwrap_or_else(|err| fail(&format!("{} ({commit}): {err}", pushed.tag)));
    if let Err(err) = versions.check_tags(std::slice::from_ref(&pushed.tag)) {
        fail_tag(&format!("{} ({commit}): {err}", pushed.tag));
    }
    require_in_main(root, &commit, &pushed.tag);
    println!("check-release-version: OK (push {})", pushed.tag);
}

fn require_in_main(root: &Path, commit: &str, tag: &str) {
    let in_main = develop_tools_core::git(root)
        .args([
            "merge-base",
            "--is-ancestor",
            commit,
            &format!("refs/heads/{RELEASE_BRANCH}"),
        ])
        .status();
    match in_main {
        Ok(status) if status.success() => {}
        Ok(status) if status.code() == Some(1) => {
            fail(&format!(
                "{tag} の commit は {RELEASE_BRANCH} に含まれていません"
            ));
        }
        Ok(status) => fail(
            &develop_tools_core::process::ChildFailure::from_status(
                status,
                Some("ancestor_check_failed"),
            )
            .to_string(),
        ),
        Err(error) => fail(&format!("merge-base を起動できません: {error}")),
    }
}
