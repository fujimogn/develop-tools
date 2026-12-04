use develop_tsrs::{Help, check_tsrs_main};

fn main() {
    let help = Help::new(
            "check-tsrs [repo-install-root]",
            "check-tsrs — repo の tsrs 固定版とネイティブ起動を検査します。",
            "現在のディレクトリ、または指定の install root で manifest と Bun lock を共通 pin と照合し、検証済みのネイティブコンパイラの版を表示します。",
            "なし。依存の取得やファイルの変更はしません。",
        )
        .exit("0 = 固定版を確認、1 = 設定・依存・起動のいずれかが不正");
    check_tsrs_main(help);
}
