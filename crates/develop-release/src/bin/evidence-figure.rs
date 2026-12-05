use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::{Error, ErrorKind, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

const USAGE: &str = "evidence-figure <input.toml> <output.svg> | check-dir <directory>";
const INVALID: &str = "evidence_figure_invalid_input";

fn run(args: &[String]) -> Result<(), String> {
    match args {
        [flag] if matches!(flag.as_str(), "--help" | "-h") => {
            print!(
                "{}",
                develop_tools_core::cli_help::Help::new(
                    USAGE,
                    "Render TOML evidence figures and check committed SVG pairs.",
                    "Generation uses the specified input and output paths. check-dir compares immediate TOML/SVG pairs byte for byte.",
                    "Generation replaces only the requested SVG after rendering succeeds. check-dir is read-only.",
                )
                .exit("0 = generated or matched; 1 = invalid input, I/O failure, or a missing or stale pair")
                .render(),
            );
            Ok(())
        }
        [command, directory] if command == "check-dir" => check_directory(Path::new(directory)),
        [input, output] => {
            let (input, output) = (Path::new(input), Path::new(output));
            if !has_extension(input, "toml") || !has_extension(output, "svg") {
                return Err(USAGE.to_owned());
            }
            // A symlinked destination must never overwrite the source (or another file).
            match fs::symlink_metadata(output) {
                Ok(meta) if !meta.is_file() => {
                    return Err(format!(
                        "{INVALID}: expected a regular output file: {}",
                        output.display()
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(io_error(output, &error)),
            }
            let svg = render_file(input)?;
            write_svg(output, svg.as_bytes()).map_err(|error| io_error(output, &error))
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn write_svg(output: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..32 {
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let temporary = output.with_file_name(format!(
            ".evidence-figure-{}-{sequence}.tmp",
            std::process::id()
        ));
        let mut file = match fs::File::create_new(&temporary) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = file.write_all(bytes);
        drop(file);
        // Replace the pathname only after writing all bytes. Existing hardlinks
        // keep their original inode, and concurrent readers see a complete SVG.
        let result = written.and_then(|()| fs::rename(&temporary, output));
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        return result;
    }
    Err(Error::new(
        ErrorKind::AlreadyExists,
        "could not reserve a temporary SVG file",
    ))
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension().is_some_and(|value| value == extension)
}

fn check_directory(directory: &Path) -> Result<(), String> {
    let entries = fs::read_dir(directory).map_err(|error| io_error(directory, &error))?;
    let mut sources = BTreeSet::new();
    for entry in entries {
        let path = entry.map_err(|error| io_error(directory, &error))?.path();
        if has_extension(&path, "toml") || has_extension(&path, "svg") {
            sources.insert(path.with_extension("toml"));
        }
    }
    if sources.is_empty() {
        return Err(format!(
            "{INVALID}: no figure pairs in {}",
            directory.display()
        ));
    }
    for source in sources {
        let output = source.with_extension("svg");
        if !source
            .try_exists()
            .map_err(|error| io_error(&source, &error))?
        {
            return Err(format!(
                "evidence_figure_missing_toml: {}\nRestore the TOML source for {}.",
                source.display(),
                output.display(),
            ));
        }
        let expected = render_file(&source)?;
        match fs::read(&output) {
            Ok(actual) if actual == expected.as_bytes() => {}
            Ok(_) => return Err(stale_error("evidence_figure_stale", &source, &output)),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(stale_error("evidence_figure_missing_svg", &source, &output));
            }
            Err(error) => return Err(io_error(&output, &error)),
        }
    }
    Ok(())
}

fn stale_error(code: &str, source: &Path, output: &Path) -> String {
    let quote = |path: &Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
    format!(
        "{code}: {}\nRegenerate: evidence-figure {} {}",
        output.display(),
        quote(source),
        quote(output),
    )
}

fn io_error(path: &Path, error: &std::io::Error) -> String {
    format!("evidence_figure_io: {}: {error}", path.display())
}

fn render_file(path: &Path) -> Result<String, String> {
    let file = fs::read_to_string(path).map_err(|error| io_error(path, &error))?;
    render(&file).map_err(|error| format!("{error} ({})", path.display()))
}

fn render(input: &str) -> Result<String, String> {
    let parsed = DeTable::parse(input).map_err(|error| format!("{INVALID}: {error}"))?;
    let table = parsed.get_ref();
    let title = field_text(table, "title", 26)?;
    let subtitle = field_text(table, "subtitle", 40)?;
    match field(table, "kind").and_then(DeValue::as_str) {
        Some("comparison") => render_comparison(input, table, title, subtitle),
        Some("layout") => render_layout(table, title, subtitle),
        _ => Err(format!("{INVALID}: kind must be comparison or layout")),
    }
}

// Size the text conservatively in half-em units for the Japanese font fallback.
fn short_text(value: &str, field: &str, max_units: usize) -> Result<String, String> {
    let units = value
        .chars()
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum::<usize>();
    if value.trim().is_empty()
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
        || units > max_units * 2
    {
        return Err(format!(
            "{INVALID}: {field} must be nonempty single-line text (up to {max_units} full-width characters)"
        ));
    }
    Ok(xml_escape(value))
}

fn field<'a, 'i>(table: &'a DeTable<'i>, key: &str) -> Option<&'a DeValue<'i>> {
    table.get(key).map(Spanned::get_ref)
}

fn field_text(table: &DeTable<'_>, key: &str, max_units: usize) -> Result<String, String> {
    let value = field(table, key)
        .and_then(DeValue::as_str)
        .ok_or_else(|| format!("{INVALID}: {key} must be a string"))?;
    short_text(value, key, max_units)
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

const NUMBER_FORMAT: &str = "evidence_figure_number_format";
const NUMBER_RANGE: &str = "evidence_figure_number_range";
const MAX_DECIMAL_PLACES: u32 = 38;

#[derive(Clone, Copy)]
struct Decimal {
    mantissa: i128,
    places: u32,
}

impl Decimal {
    fn from_decimal(input: &str) -> Result<Self, &'static str> {
        let unsigned = input.strip_prefix(['+', '-']).unwrap_or(input);
        let (integer, fraction) = match unsigned.split_once('.') {
            Some((integer, fraction)) if !fraction.is_empty() => (integer, fraction),
            Some(_) => return Err(NUMBER_FORMAT),
            None => (unsigned, ""),
        };
        if integer.is_empty()
            || !integer
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return Err(NUMBER_FORMAT);
        }

        let integer = integer.trim_start_matches('0');
        let fraction = fraction.trim_end_matches('0');
        let places = u32::try_from(fraction.len()).map_err(|_| NUMBER_RANGE)?;
        if places > MAX_DECIMAL_PLACES {
            return Err(NUMBER_RANGE);
        }
        if integer.is_empty() && fraction.is_empty() {
            return Ok(Self {
                mantissa: 0,
                places: 0,
            });
        }
        let sign = if input.starts_with('-') { "-" } else { "" };
        let mantissa = format!("{sign}{integer}{fraction}")
            .parse()
            .map_err(|_| NUMBER_RANGE)?;
        Ok(Self { mantissa, places })
    }

    fn units_at(self, places: u32) -> Option<i128> {
        self.mantissa
            .checked_mul(10_i128.checked_pow(places - self.places)?)
    }
}

impl std::fmt::Display for Decimal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.places == 0 {
            return self.mantissa.fmt(formatter);
        }
        let absolute = self.mantissa.unsigned_abs();
        let divisor = 10_u128.pow(self.places);
        let sign = if self.mantissa < 0 { "-" } else { "" };
        write!(
            formatter,
            "{sign}{}.{:0width$}",
            absolute / divisor,
            absolute % divisor,
            width = self.places as usize,
        )
    }
}

fn measurement(input: &str, table: &DeTable<'_>, key: &str) -> Result<Decimal, String> {
    let item = field(table, key)
        .and_then(DeValue::as_table)
        .ok_or_else(|| format!("{INVALID}: {key} must contain value and source"))?;
    // Use the source span because decoding TOML numbers removes separators.
    let format_error =
        || format!("{NUMBER_FORMAT}: {key}.value must be a plain decimal integer or fraction");
    let token = item
        .get("value")
        .filter(|value| matches!(value.get_ref(), DeValue::Integer(_) | DeValue::Float(_)))
        .and_then(|value| input.get(value.span()))
        .ok_or_else(format_error)?;
    let value = Decimal::from_decimal(token).map_err(|code| {
        if code == NUMBER_FORMAT {
            format_error()
        } else {
            format!("{NUMBER_RANGE}: {key}.value must fit in i128 with at most {MAX_DECIMAL_PLACES} decimal places")
        }
    })?;
    let valid_source = field(item, "source")
        .and_then(DeValue::as_str)
        .and_then(|source| source.rsplit_once(':'))
        .is_some_and(|(file, lines)| {
            let valid_line = |line: &str| line.parse::<u32>().is_ok_and(|n| n > 0);
            !file.is_empty()
                && !file.chars().any(char::is_control)
                && lines.split_once('-').map_or_else(
                    || valid_line(lines),
                    |(first, last)| valid_line(first) && valid_line(last),
                )
        });
    if !valid_source {
        return Err(format!(
            "{INVALID}: {key}.source must be file:line or file:first-last"
        ));
    }
    Ok(value)
}

fn start_svg(height: u32, title: &str, subtitle: &str) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="720" height="{height}" viewBox="0 0 720 {height}" role="img" aria-labelledby="title description">
<title id="title">{title}</title>
<desc id="description">{subtitle}</desc>
<rect x="1" y="1" width="718" height="{}" rx="19" fill="#f8fafc" stroke="#94a3b8" stroke-width="2"/>
<g font-family="'Hiragino Sans', 'Yu Gothic UI', 'Meiryo', 'Noto Sans CJK JP', 'Noto Sans JP', system-ui, sans-serif" fill="#18283a">
<text x="32" y="47" font-size="24" font-weight="700">{title}</text>
<text x="32" y="74" font-size="16" fill="#475569">{subtitle}</text>
"##,
        height - 2
    )
}

fn improvement_label(summary: &str, metric: &str, before: i128, after: i128) -> String {
    if summary == "speedup" && after > 0 {
        format!("約 {:.2} 倍高速", before as f64 / after as f64)
    } else {
        format!(
            "{metric} −{:.2}%",
            (before - after) as f64 / before as f64 * 100.0
        )
    }
}

fn bar_width(value: i128, largest: i128) -> f64 {
    656.0 * (value as f64 / largest as f64)
}

fn render_comparison(
    input: &str,
    table: &DeTable<'_>,
    title: String,
    subtitle: String,
) -> Result<String, String> {
    let metric = field_text(table, "metric", 28)?;
    let unit = field_text(table, "unit", 8)?;
    let before = measurement(input, table, "before")?;
    let after = measurement(input, table, "after")?;
    let aa = measurement(input, table, "aa")?;
    if before.mantissa <= 0 || after.mantissa < 0 || aa.mantissa < 0 {
        return Err(format!(
            "{INVALID}: before must be positive; after and aa must be nonnegative"
        ));
    }
    let summary = field(table, "summary")
        .and_then(DeValue::as_str)
        .filter(|summary| matches!(*summary, "speedup" | "percent"))
        .ok_or_else(|| format!("{INVALID}: summary must be speedup or percent"))?;
    let supplied = if field(table, "ab").is_some() || field(table, "ba").is_some() {
        Some([
            measurement(input, table, "ab")?,
            measurement(input, table, "ba")?,
        ])
    } else {
        None
    };
    let places = [before, after, aa]
        .into_iter()
        .chain(supplied.into_iter().flatten())
        .map(|value| value.places)
        .max()
        .unwrap_or(0);
    let align = |value: Decimal, field: &str| {
        value.units_at(places).ok_or_else(|| format!(
            "{NUMBER_RANGE}: {field}.value overflows i128 when aligned to {places} decimal places"
        ))
    };
    let before_units = align(before, "before")?;
    let after_units = align(after, "after")?;
    let aa_units = align(aa, "aa")?;
    // Both bar values are nonnegative, so their signed difference fits in i128.
    let difference = before_units - after_units;
    let paired = match supplied {
        Some([ab, ba]) => [align(ab, "ab")?, align(ba, "ba")?],
        None => [difference; 2],
    };
    let (conclusion, color) = if paired
        .iter()
        .all(|&delta| -aa_units <= delta && delta <= aa_units)
    {
        ("差は A/A 幅内".to_owned(), "#334155")
    } else if paired.iter().all(|&delta| delta > aa_units) && difference > 0 {
        (
            improvement_label(summary, &metric, before_units, after_units),
            "#075985",
        )
    } else if paired.iter().all(|&delta| delta < -aa_units) && difference < 0 {
        (format!("{metric} 増加（A/A 幅超）"), "#9a3412")
    } else {
        ("A/A 幅を超える差は両順で確認できず".to_owned(), "#334155")
    };
    let mut svg = start_svg(348, &title, &subtitle);
    writeln!(
        svg,
        r##"<text x="32" y="111" font-size="16" font-weight="600">{metric}・短いほど優秀</text>"##
    )
    .unwrap();
    let largest = before_units.max(after_units);
    for (label, value, units, color, y) in [
        ("変更前", before, before_units, "#64748b", 151),
        ("変更後", after, after_units, "#0369a1", 211),
    ] {
        let width = bar_width(units, largest);
        writeln!(
            svg,
            r##"<text x="32" y="{y}" font-size="16" font-weight="600">{label}</text>
<text x="688" y="{y}" text-anchor="end" font-size="18" font-weight="700">{value} {unit}</text>
<rect x="32" y="{}" width="656" height="14" rx="7" fill="#e2e8f0"/>
<rect x="32" y="{}" width="{width:.2}" height="14" rx="7" fill="{color}"/>"##,
            y + 10,
            y + 10
        )
        .unwrap();
    }
    writeln!(
        svg,
        r##"<path d="M32 264H688" stroke="#cbd5e1"/>
<text x="32" y="297" font-size="22" font-weight="700" fill="{color}">{conclusion}</text>
<text x="32" y="325" font-size="15" fill="#475569">A/A 最大絶対対差 {aa} {unit}</text>"##
    )
    .unwrap();
    Ok(finish(svg))
}

fn render_layout(table: &DeTable<'_>, title: String, subtitle: String) -> Result<String, String> {
    let caption = field_text(table, "caption", 48)?;
    let regions = field(table, "regions")
        .and_then(DeValue::as_array)
        .filter(|regions| regions.len() == 2)
        .ok_or_else(|| format!("{INVALID}: layout requires two regions (working, persistent)"))?;
    let boxes = |region: &DeTable<'_>| -> Result<Vec<String>, String> {
        let items = field(region, "boxes")
            .and_then(DeValue::as_array)
            .filter(|items| (1..=6).contains(&items.len()))
            .ok_or_else(|| format!("{INVALID}: each region requires 1–6 boxes"))?;
        items
            .iter()
            .map(|item| {
                let value = item
                    .get_ref()
                    .as_str()
                    .ok_or_else(|| format!("{INVALID}: box must be a string"))?;
                short_text(value, "box", 19)
            })
            .collect()
    };
    let regions = regions
        .iter()
        .zip(["working", "persistent"])
        .map(|(region, role)| {
            let region = region
                .get_ref()
                .as_table()
                .filter(|region| field(region, "role").and_then(DeValue::as_str) == Some(role))
                .ok_or_else(|| format!("{INVALID}: expected region role {role}"))?;
            Ok((field_text(region, "name", 14)?, boxes(region)?))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let rows = regions
        .iter()
        .map(|(_, boxes)| boxes.len())
        .max()
        .unwrap_or(1) as u32;
    let region_height = 60 + rows * 50;
    let mut svg = start_svg(162 + region_height, &title, &subtitle);
    let link_y = 101 + region_height / 2;
    writeln!(svg, r##"<path d="M340 {link_y}H380" stroke="#64748b" stroke-width="2" stroke-dasharray="5 4"/>"##).unwrap();
    for ((name, labels), (x, fill, border)) in regions
        .iter()
        .zip([(32, "#e4f4eb", "#6b9d83"), (380, "#e8eef6", "#8298af")])
    {
        writeln!(svg, r##"<rect x="{x}" y="101" width="308" height="{region_height}" rx="14" fill="{fill}" stroke="{border}" stroke-width="2"/>
<text x="{}" y="138" font-size="19" font-weight="700">{name}</text>"##, x + 17).unwrap();
        for (index, label) in labels.iter().enumerate() {
            let y = 151 + index * 50;
            writeln!(svg, r##"<rect x="{}" y="{y}" width="274" height="36" rx="8" fill="#ffffff" stroke="{border}"/>
<text x="{}" y="{}" font-size="15" font-weight="600">{label}</text>"##, x + 17, x + 29, y + 23).unwrap();
        }
    }
    writeln!(
        svg,
        r##"<text x="32" y="{}" font-size="14" fill="#475569">{caption}</text>"##,
        139 + region_height
    )
    .unwrap();
    Ok(finish(svg))
}

fn finish(mut svg: String) -> String {
    svg.push_str("</g>\n</svg>\n");
    svg
}

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
