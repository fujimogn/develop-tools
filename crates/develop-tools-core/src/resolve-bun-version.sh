
mise=
legacy=
if [[ -e .config/mise.toml || -L .config/mise.toml ]]; then
  mise=$(fixed_toml_version .config/mise.toml tools bun)
fi
if [[ -e .tool-versions || -L .tool-versions ]]; then
  if [[ ! -f .tool-versions || ! -r .tool-versions ]]; then
    printf '%s\n' 'develop-bun-version: .tool-versions を読めない' >&2
    exit 1
  fi
  if ! legacy=$(LC_ALL=C awk '
    {
      # Normalize legacy line separators before stripping comments.
      n = split($0, lines, /[\r\013\014\034-\036]|\302\205|\342\200[\250\251]/)
      for (i = 1; i <= n; i++) {
        line = lines[i]
        sub(/#.*/, "", line)
        gsub(/[\037]|\302\240|\341\232\200|\342\200[\200-\212\257]|\342\201\237|\343\200\200/, " ", line)
        sub(/^[ \t]+/, "", line)
        sub(/[ \t]+$/, "", line)
        fields_count = split(line, fields, /[ \t]+/)
        if (fields[1] != "bun") continue
        if (fields_count != 2 || fields[2] !~ /^[0-9]+\.[0-9]+\.[0-9]+$/) exit 2
        if (pin != "") exit 3
        pin = fields[2]
      }
    }
    END { if (pin != "") print pin }
  ' .tool-versions); then
    # The awk result is discarded on any error.
    printf '%s\n' 'develop-bun-version: .tool-versions は固定した x.y.z を一つだけ書く（複数行も不可）' >&2
    exit 1
  fi
fi
if [[ -z $mise && -z $legacy ]]; then
  printf '%s\n' 'develop-bun-version: bun の版が .config/mise.toml にも .tool-versions にも無い' >&2
  exit 1
fi
if [[ -n $mise && -n $legacy && $mise != "$legacy" ]]; then
  printf '%s\n' 'develop-bun-version: bun の版が食い違う' >&2
  exit 1
fi
printf 'version=%s\n' "${mise:-$legacy}" >> "$GITHUB_OUTPUT"
