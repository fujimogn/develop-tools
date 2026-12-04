//! Compatibility contract for the generated Bun version setup.

pub const MISE: &str = ".config/mise.toml";
pub const LEGACY: &str = ".tool-versions";
pub const STEP_NAME: &str = "Resolve Bun version";
pub const STEP_ID: &str = "develop-bun-version";
pub const SETUP_ACTION: &str = "oven-sh/setup-bun@0c5077e51419868618aeaa5fe8019c62421857d6";
pub const SETUP_VERSION_INPUT: &str = "${{ steps.develop-bun-version.outputs.version }}";
type Diagnostic = (&'static str, String);

const LEGACY_BODY: &str = r##"import os, re, sys, tomllib
FIXED = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+")
def fail(message):
    sys.exit("develop-bun-version: " + message)
declared = {}
try:
    with open(".config/mise.toml", "rb") as handle:
        tools = tomllib.load(handle).get("tools")
except FileNotFoundError:
    pass
except (OSError, tomllib.TOMLDecodeError) as error:
    fail(".config/mise.toml を読めない: %s" % error)
else:
    value = tools.get("bun") if isinstance(tools, dict) else None
    if not isinstance(value, str) or not FIXED.fullmatch(value):
        fail(".config/mise.toml の [tools].bun は固定した x.y.z の文字列にする")
    declared[".config/mise.toml"] = value
try:
    with open(".tool-versions", encoding="utf-8") as handle:
        lines = handle.read().splitlines()
except FileNotFoundError:
    lines = []
except (OSError, UnicodeDecodeError) as error:
    fail(".tool-versions を読めない: %s" % error)
for line in lines:
    fields = line.split("#", 1)[0].split()
    if fields[:1] == ["bun"]:
        if len(fields) != 2 or not FIXED.fullmatch(fields[1]):
            fail(".tool-versions の bun は固定した x.y.z を 1 つだけ書く")
        if ".tool-versions" in declared:
            fail(".tool-versions に bun が複数ある")
        declared[".tool-versions"] = fields[1]
if not declared:
    fail("bun の版が .config/mise.toml にも .tool-versions にも無い")
if len(set(declared.values())) != 1:
    fail("bun の版が食い違う: %r" % declared)
"##;
pub const BUN_VERSION_OUTPUT_LINE: &str = r#"open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8").write("version=%s\n" % next(iter(declared.values())))"#;

/// The legacy generator still ships this command until the Rust resolver pin is required.
pub fn legacy_command(isolated: bool) -> String {
    let interpreter = if isolated {
        "python3 -I -"
    } else {
        "python3 -"
    };
    format!("{interpreter} <<'PY'\n{LEGACY_BODY}{BUN_VERSION_OUTPUT_LINE}\nPY\n")
}

fn fixed(version: &str) -> bool {
    let mut parts = version.split('.');
    let decimal = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    (0..3).all(|_| parts.next().is_some_and(decimal)) && parts.next().is_none()
}

fn mise_version(text: &str) -> Result<String, Diagnostic> {
    let table: toml::Table = text.parse().map_err(|_| {
        (
            "bun_version_mise_toml_invalid",
            format!("{MISE} を正しい TOML に直してください"),
        )
    })?;
    table
        .get("tools")
        .and_then(|tools| tools.get("bun"))
        .and_then(toml::Value::as_str)
        .filter(|version| fixed(version))
        .map(str::to_owned)
        .ok_or_else(|| {
            (
                "bun_version_mise_declaration_invalid",
                format!("{MISE} の [tools].bun に固定版 x.y.z を書いてください"),
            )
        })
}

fn legacy_version(text: &str) -> Result<Option<String>, Diagnostic> {
    let mut declared = None;
    // Python の splitlines と split が Rust の標準メソッドより広く扱う境界も保つ。
    let lines = text.split([
        '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
    ]);
    for line in lines {
        let content = line.split_once('#').map_or(line, |(before, _)| before);
        let mut fields = content
            .split(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
            .filter(|field| !field.is_empty());
        if fields.next() != Some("bun") {
            continue;
        }
        let version = fields.next().filter(|version| fixed(version));
        let Some(version) = version.filter(|_| fields.next().is_none()) else {
            return Err((
                "bun_version_legacy_declaration_invalid",
                format!("{LEGACY} の bun 行に固定版 x.y.z を1つ書いてください"),
            ));
        };
        if declared.replace(version).is_some() {
            return Err((
                "bun_version_legacy_duplicate",
                format!("{LEGACY} の bun 行を1つにしてください"),
            ));
        }
    }
    Ok(declared.map(str::to_owned))
}

/// Resolve the version from the caller's checkout inputs in resolver order.
pub fn resolve(
    read: impl Fn(&str) -> Result<Option<String>, Diagnostic>,
) -> Result<String, Diagnostic> {
    let mise = read(MISE)?.as_deref().map(mise_version).transpose()?;
    let legacy = read(LEGACY)?
        .as_deref()
        .map(legacy_version)
        .transpose()?
        .flatten();
    match (mise, legacy) {
        (Some(mise), Some(legacy)) if mise != legacy => Err((
            "bun_version_conflict",
            format!("{MISE} ({mise}) と {LEGACY} ({legacy}) の版を揃えてください"),
        )),
        (Some(version), _) | (_, Some(version)) => Ok(version),
        _ => Err((
            "bun_version_missing",
            format!("{MISE} の [tools].bun に固定版 x.y.z を書いてください"),
        )),
    }
}
