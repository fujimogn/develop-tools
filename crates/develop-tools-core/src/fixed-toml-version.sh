# Inspect line-based TOML declarations before any tool is installed.
fixed_toml_version() {
  if [[ ! -f $1 || ! -r $1 ]]; then
    printf '%s\n' "$1 を読めない" >&2
    return 1
  fi
  LC_ALL=C awk -v table="$2" -v wanted="$3" -f - "$1" <<'FIXED_TOML'
function trim(s) {
    sub(/^[ \t]+/, "", s)
    sub(/[ \t]+$/, "", s)
    return s
}
function fail() {
    print FILENAME ":" FNR " を読めない: unsupported or duplicate TOML declaration" > "/dev/stderr"
    bad = 1
    exit 1
}
function ancestors(path,    parts,i,prefix,n) {
    n = split(path, parts, SUBSEP)
    for (i = 1; i < n; i++) {
        prefix = prefix (i == 1 ? "" : SUBSEP) parts[i]
        if (assigned[prefix]) fail()
        implicit[prefix] = 1
    }
}
# Keep the syntax around multilines, including an inline table's closing
# brace. Collapse their contents since a fixed version must be single-line.
function uncomment(s,    i,c,q,head,delimiter,tail,stop) {
    for (i = 1; i <= length(s); i++) {
        c = substr(s, i, 1)
        if (q == "\"" && c == "\\") { i++; continue }
        if (q != "" && c == q) q = ""
        else if (q == "" && (c == "\"" || c == "'")) {
            delimiter = c c c
            if (substr(s, i, 3) != delimiter) { q = c; continue }
            head = substr(s, 1, i - 1)
            if (head !~ /=[ \t]*$/) fail()
            tail = substr(s, i + 3)
            stop = index(tail, delimiter)
            if (!stop) {
                multi = delimiter
                pending = head
                return ""
            }
            if (c == "\"" && index(substr(tail, 1, stop - 1), "\\")) fail()
            s = head "\"\"" substr(tail, stop + 3)
            i++
        }
        else if (q == "" && c == "#") return substr(s, 1, i - 1)
    }
    if (q != "") fail()
    return s
}
function key(s,    part,out) {
    s = trim(s)
    while (match(s, keyPart)) {
        part = substr(s, 1, RLENGTH)
        s = trim(substr(s, RLENGTH + 1))
        if (part ~ /^["']/) part = substr(part, 2, length(part) - 2)
        # A quoted dot is a literal key character, while SUBSEP separates components.
        out = out (out == "" ? "" : SUBSEP) part
        if (s == "") return out
        if (substr(s, 1, 1) != ".") break
        s = trim(substr(s, 2))
    }
    fail()
}
# The supported one-line values in other keys may also be arrays or inline
# tables. Consume the whole value and reject duplicates in inline tables.
function value(    c,id,name,closing,token) {
    rest = trim(rest)
    c = substr(rest, 1, 1)
    if (c == "[" || c == "{") {
        closing = (c == "[" ? "]" : "}")
        id = ++sequence
        rest = trim(substr(rest, 2))
        while (substr(rest, 1, 1) != closing) {
            if (c == "{") {
                if (!match(rest, keyPart)) fail()
                token = substr(rest, 1, RLENGTH)
                rest = trim(substr(rest, RLENGTH + 1))
                name = key(token)
                if (substr(rest, 1, 1) != "=" || inline[id, name]++) fail()
                rest = substr(rest, 2)
            }
            value()
            if (substr(rest, 1, 1) == closing) break
            if (substr(rest, 1, 1) != ",") fail()
            rest = trim(substr(rest, 2))
            if (c == "{" && substr(rest, 1, 1) == closing) fail()
        }
        rest = trim(substr(rest, 2))
    } else {
        if (!match(rest, scalar)) fail()
        rest = trim(substr(rest, RLENGTH + 1))
    }
}
BEGIN {
    basic = "\"([^\"\\\\]|\\\\[btnfr\"\\\\])*\""
    literal = "'[^']*'"
    keyPart = "^([A-Za-z0-9_-]+|\"[^\"\\\\]+\"|'[^']+')"
    scalar = "^(" basic "|" literal "|true|false|[+-]?(0|[1-9][0-9]*)(\\.[0-9]+)?([eE][+-]?[0-9]+)?)"
}
{
    sub(/\r$/, "")
    if ($0 ~ /[\001-\010\013-\037\177]/) fail()
    if (multi != "") {
        stop = index($0, multi)
        if (multi == "\"\"\"" && index(stop ? substr($0, 1, stop - 1) : $0, "\\")) fail()
        if (!stop) next
        $0 = pending "\"\"" substr($0, stop + 3)
        multi = pending = ""
    }
    if ($0 ~ /^[ \t]*#/) next
    line = trim(uncomment($0))
    if (line == "") next
    if (line ~ /^\[/) {
        if (line !~ /^\[[^]]+\]$/) fail()
        section = key(substr(line, 2, length(line) - 2))
        if (section == table SUBSEP wanted || index(section, table SUBSEP wanted SUBSEP) == 1) fail()
        ancestors(section)
        if (sections[section]++ || assigned[section]) fail()
        next
    }
    if (!match(line, /^[^=]+=/)) fail()
    token = substr(line, 1, RLENGTH - 1)
    raw = trim(substr(line, RLENGTH + 1))
    name = key(token)
    full = (section == "" ? name : section SUBSEP name)
    ancestors(full)
    if (assigned[full]++ || sections[full] || implicit[full]) fail()
    if (full == table || index(full, table SUBSEP wanted SUBSEP) == 1) fail()
    if (full == table SUBSEP wanted) {
        if (raw !~ /^("[0-9]+\.[0-9]+\.[0-9]+"|'[0-9]+\.[0-9]+\.[0-9]+')$/) {
            print FILENAME ": " wanted " は固定した x.y.z の文字列にする" > "/dev/stderr"
            bad = 1
            exit 1
        }
        pin = substr(raw, 2, length(raw) - 2)
    } else {
        rest = raw
        value()
        if (rest != "") fail()
    }
}
END {
    if (bad) exit 1
    if (multi != "") fail()
    if (pin == "") {
        print FILENAME ": " wanted " に固定した x.y.z の文字列が必要" > "/dev/stderr"
        exit 1
    }
    print pin
}
FIXED_TOML
}
