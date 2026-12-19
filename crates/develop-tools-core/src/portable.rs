//! Unix と Windows で書き方が違う file と path の操作を 1 か所に置く。
//!
//! Unix の動きはこの module を通す前と同じにする（同じ system call を呼ぶ）。Windows では、
//! 守る物が言える所だけを代わりの形で守る:
//! - `O_NOFOLLOW` が無いので、開く前に `symlink_metadata` で link を拒む。
//! - mode（権限の bit）が無いので、置き場（利用者の profile）の ACL に任せて何もしない。
//! - 実行の bit が無いので、通常の file なら実行できるとみなす。
//! - Git の path は UTF-8 で出るので、UTF-8 として読む。

use std::ffi::OsStr;
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

/// Git の出力の byte 列を `OsStr` として読む。
///
/// Unix の path は任意の byte 列で、そのまま `OsStr` になる。Windows の Git は path を UTF-8 で
/// 出す。UTF-8 でない byte 列は Windows の path にならないため、置換文字の 1 文字（どの実在の
/// path とも一致しない）として扱う。
pub fn os_str_from_bytes(bytes: &[u8]) -> &OsStr {
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStrExt::from_bytes(bytes)
    }
    #[cfg(not(unix))]
    {
        OsStr::new(std::str::from_utf8(bytes).unwrap_or("\u{FFFD}"))
    }
}

/// 最後の要素の symlink を辿らずに `path` を開く。`unix_flags` は Unix で `O_NOFOLLOW` に足す
/// flag（`O_NONBLOCK` など）。Windows では開く前に link を拒む。
pub fn open_no_follow(options: &OpenOptions, path: &Path, unix_flags: i32) -> io::Result<File> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut options = options.clone();
    #[cfg(unix)]
    {
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            libc::O_NOFOLLOW | unix_flags,
        );
    }
    #[cfg(not(unix))]
    {
        let _ = unix_flags;
        if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err(io::Error::other("symlink は辿りません"));
        }
    }
    options.open(path)
}

/// 実行できる file か。Unix は実行の bit のどれか、Windows は通常の file。
pub fn is_executable(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

/// 開いた file の mode を `mode` にする。Windows では何もしない。
pub fn set_file_mode(file: &File, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (file, mode);
        Ok(())
    }
}

/// `path` の mode を `mode` にする（link は辿る）。Windows では何もしない。
pub fn set_path_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// `link` に `target` を指す symlink を作る。Windows は file と directory で作り方が違うので、
/// `target`（相対なら `link` の親から見た先）が directory なら directory の link にする。
/// Windows で管理者なしに作るには Developer Mode が要る。
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        let resolved = match link.parent() {
            Some(parent) => parent.join(target),
            None => target.to_path_buf(),
        };
        if resolved.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
}

/// `metadata` の mode。Windows は mode を持たないので `None`。
pub fn mode(metadata: &Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(metadata.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

/// Windows の `canonicalize` が付ける verbatim の接頭辞（`\\?\C:\`・`\\?\UNC\`）を外す。
/// Git for Windows などの外の道具は verbatim の path を読めない。他の path はそのまま返す。
pub fn without_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}").into();
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.into(),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verbatim_prefix_is_removed_from_drive_and_unc_paths() {
        use std::path::PathBuf;
        let strip = |path: &str| without_verbatim_prefix(PathBuf::from(path));
        assert_eq!(
            strip(r"\\?\C:\repo\.git\index"),
            PathBuf::from(r"C:\repo\.git\index")
        );
        assert_eq!(
            strip(r"\\?\UNC\server\share\x"),
            PathBuf::from(r"\\server\share\x")
        );
        assert_eq!(
            strip("/home/repo/.git/index"),
            PathBuf::from("/home/repo/.git/index")
        );
        assert_eq!(strip(r"\\?\Volume{x}\y"), PathBuf::from(r"\\?\Volume{x}\y"));
    }

    #[test]
    fn utf8_paths_round_trip() {
        assert_eq!(
            os_str_from_bytes("docs/設計.md".as_bytes()),
            OsStr::new("docs/設計.md")
        );
    }

    #[cfg(unix)]
    #[test]
    fn open_no_follow_refuses_a_final_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, "x").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let mut options = OpenOptions::new();
        options.read(true);
        assert!(open_no_follow(&options, &target, 0).is_ok());
        assert!(open_no_follow(&options, &link, 0).is_err());
    }
}
