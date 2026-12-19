#[cfg(windows)]
fn main() {
    develop_tools_core::platform::windows_unsupported("run-heavy-check")
}

#[cfg(unix)]
fn main() {
    unix::main()
}

/// Unix の process group・signal・RAM disk に依る本体。Windows では入口で止まる。
#[cfg(unix)]
mod unix {
    use develop_tools_core::heavy_check::{
        self, MonotonicClock,
        state::{NativeFilesystem, OsAccount},
    };
    pub fn main() {
        std::process::exit(heavy_check::run(
            std::env::args_os().skip(1).collect(),
            &OsAccount,
            &NativeFilesystem,
            &MonotonicClock::default(),
        ));
    }
}
