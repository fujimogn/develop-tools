//! OS の差を入口で扱う部品。
//!
//! Unix にしか無い機能に依る道具は、Windows では main の最初（書き込みの前）で
//! [`windows_unsupported`] を呼んで止まる。成功に読み替えず、機能を黙って省かない。

/// Windows で未対応の道具が止まるときの終了値（sysexits の EX_UNAVAILABLE）。
pub const WINDOWS_UNSUPPORTED_EXIT: i32 = 69;

/// `windows_unsupported: <tool>` を stderr に出し、[`WINDOWS_UNSUPPORTED_EXIT`] で終わる。
pub fn windows_unsupported(tool: &str) -> ! {
    eprintln!("{}", windows_unsupported_message(tool));
    std::process::exit(WINDOWS_UNSUPPORTED_EXIT)
}

/// [`windows_unsupported`] が出す 1 行。
pub fn windows_unsupported_message(tool: &str) -> String {
    format!("windows_unsupported: {tool}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_message_names_the_tool() {
        assert_eq!(
            super::windows_unsupported_message("run-heavy-check"),
            "windows_unsupported: run-heavy-check"
        );
    }
}
