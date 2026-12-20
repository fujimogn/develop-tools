use toml::de::DeTable;

use super::{INVALID, field};

/// The language of the fixed labels a figure draws. Text written in the TOML
/// is never translated.
#[derive(Clone, Copy)]
pub(super) enum Locale {
    Ja,
    En,
}

impl Locale {
    /// Reads the optional top-level `locale`; it defaults to `ja`.
    pub(super) fn parse(figure: &DeTable<'_>) -> Result<Self, String> {
        match field(figure, "locale") {
            None => Ok(Self::Ja),
            Some(value) => match value.as_str() {
                Some("ja") => Ok(Self::Ja),
                Some("en") => Ok(Self::En),
                _ => Err(format!("{INVALID}: locale must be ja or en")),
            },
        }
    }

    fn pick(self, ja: &str, en: &str) -> String {
        match self {
            Self::Ja => ja,
            Self::En => en,
        }
        .to_owned()
    }

    pub(super) fn before(self) -> &'static str {
        match self {
            Self::Ja => "変更前",
            Self::En => "Before",
        }
    }

    pub(super) fn after(self) -> &'static str {
        match self {
            Self::Ja => "変更後",
            Self::En => "After",
        }
    }

    pub(super) fn faster(self, ratio: f64) -> String {
        match self {
            Self::Ja => format!("約 {ratio:.2} 倍高速"),
            Self::En => format!("{ratio:.2}x faster"),
        }
    }

    pub(super) fn within_aa(self) -> String {
        self.pick("差は A/A 幅内", "Difference within A/A range")
    }

    pub(super) fn increased(self, metric: &str) -> String {
        match self {
            Self::Ja => format!("{metric} 増加（A/A 幅超）"),
            Self::En => format!("{metric} increased (beyond A/A range)"),
        }
    }

    pub(super) fn not_confirmed(self) -> String {
        self.pick(
            "A/A 幅を超える差は両順で確認できず",
            "Beyond A/A range not confirmed in both orders",
        )
    }

    pub(super) fn lower_is_better(self, metric: &str) -> String {
        match self {
            Self::Ja => format!("{metric}・短いほど優秀"),
            Self::En => format!("{metric} · lower is better"),
        }
    }

    pub(super) fn aa_max(self, aa: &impl std::fmt::Display, unit: &str) -> String {
        match self {
            Self::Ja => format!("A/A 絶対差 {aa} {unit}"),
            Self::En => format!("A/A absolute difference {aa} {unit}"),
        }
    }

    pub(super) fn aa_missing(self) -> String {
        self.pick(
            "A/A の幅は未採取。差の大きさは判定していない",
            "A/A range not collected; size of difference not judged",
        )
    }

    pub(super) fn before_source(self, source: &str) -> String {
        match self {
            Self::Ja => format!("変更前の出典：{source}"),
            Self::En => format!("Before source: {source}"),
        }
    }

    pub(super) fn after_source(self, source: &str) -> String {
        match self {
            Self::Ja => format!("変更後の出典：{source}"),
            Self::En => format!("After source: {source}"),
        }
    }

    pub(super) fn win_rate(self) -> &'static str {
        match self {
            Self::Ja => "勝率",
            Self::En => "Win rate",
        }
    }

    pub(super) fn score_rate(self) -> &'static str {
        match self {
            Self::Ja => "得点率",
            Self::En => "Score rate",
        }
    }

    pub(super) fn interval_title(self, label: &str, level: &impl std::fmt::Display) -> String {
        match self {
            Self::Ja => format!("{label} {level}% 信頼区間"),
            Self::En => format!("{label} {level}% confidence interval"),
        }
    }

    pub(super) fn interval_range(
        self,
        lower: &impl std::fmt::Display,
        upper: &impl std::fmt::Display,
    ) -> String {
        match self {
            Self::Ja => format!("{lower}% 〜 {upper}%"),
            Self::En => format!("{lower}% – {upper}%"),
        }
    }

    pub(super) fn interval_method(self, method: &str) -> String {
        match self {
            Self::Ja => format!("区間の方法：{method}"),
            Self::En => format!("Interval method: {method}"),
        }
    }

    pub(super) fn interval_source(self, source: &str) -> String {
        match self {
            Self::Ja => format!("区間の出典：{source}"),
            Self::En => format!("Interval source: {source}"),
        }
    }

    pub(super) fn verdict_title(self) -> String {
        self.pick("事前登録判定", "Preregistered verdict")
    }

    pub(super) fn verdict_result(self, value: &str) -> String {
        match self {
            Self::Ja => format!("判定結果：{value}"),
            Self::En => format!("Verdict: {value}"),
        }
    }

    pub(super) fn protocol_source(self, source: &str) -> String {
        match self {
            Self::Ja => format!("事前登録の出典：{source}"),
            Self::En => format!("Preregistration source: {source}"),
        }
    }

    pub(super) fn verdict_source(self, source: &str) -> String {
        match self {
            Self::Ja => format!("判定結果の出典：{source}"),
            Self::En => format!("Verdict source: {source}"),
        }
    }

    pub(super) fn conditions_source(self, source: &str) -> String {
        match self {
            Self::Ja => format!("条件の出典：{source}"),
            Self::En => format!("Conditions source: {source}"),
        }
    }

    pub(super) fn counts_source(self, source: &str) -> String {
        match self {
            Self::Ja => format!("局数・勝率の出典：{source}"),
            Self::En => format!("Games and win rate source: {source}"),
        }
    }

    pub(super) fn headline_rate(self, whole: i128, hundredths: i128) -> String {
        match self {
            Self::Ja => format!("勝率 {whole}.{hundredths:02}%"),
            Self::En => format!("Win rate {whole}.{hundredths:02}%"),
        }
    }

    pub(super) fn games(self, games: i128) -> String {
        match self {
            Self::Ja => format!("{games} 局"),
            Self::En => format!("{games} games"),
        }
    }

    /// The label after a count: wins, losses, draws.
    pub(super) fn outcome(self, index: usize) -> &'static str {
        match (self, index) {
            (Self::Ja, 0) => "勝",
            (Self::Ja, 1) => "敗",
            (Self::Ja, _) => "分",
            (Self::En, 0) => "wins",
            (Self::En, 1) => "losses",
            (Self::En, _) => "draws",
        }
    }

    /// The total of one breakdown row, after the bar.
    pub(super) fn total(self, total: i128, unit: &str) -> String {
        match self {
            Self::Ja => format!("計 {total} {unit}"),
            Self::En => format!("Total {total} {unit}"),
        }
    }

    pub(super) fn breakdown_source(self, source: &str) -> String {
        match self {
            Self::Ja => format!("件数の出典：{source}"),
            Self::En => format!("Counts source: {source}"),
        }
    }
}
