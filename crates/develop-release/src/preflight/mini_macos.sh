#!/bin/bash
# The caller passes a GitHub owner/repo and a full object ID using safe characters.
set -euo pipefail
repo=$1
sha=$2
[[ $repo =~ ^[a-zA-Z0-9_-]+/[a-zA-Z0-9_.-]+$ && $sha =~ ^[0-9a-f]{40}$ ]]
name=${repo#*/}
[[ $name != . && $name != .. ]]
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || {
  echo 'mini preflight requires native Darwin arm64' >&2
  exit 1
}
export PATH="$HOME/.cargo/bin:$HOME/.local/share/mise/shims:/opt/homebrew/bin:$PATH"
export CARGO_BUILD_JOBS=8
export CARGO_TERM_COLOR=never
# The encoded variables take precedence over Cargo config, even when empty.
export CARGO_ENCODED_RUSTFLAGS='' RUSTFLAGS=''
export CARGO_ENCODED_RUSTDOCFLAGS='' RUSTDOCFLAGS=''
unset CARGO_TARGET_DIR CARGO_BUILD_TARGET RUSTC_WRAPPER
canonical="$HOME/Develop/$name"
origin=$(git -C "$canonical" config --get remote.origin.url)
case "${origin%.git}" in
  "https://github.com/$repo"|"git@github.com:$repo"|"ssh://git@github.com/$repo") ;;
  *) echo 'mini canonical origin does not match the requested repo' >&2; exit 1 ;;
esac
# Files written by the check stay in its own worktree.
export TMPDIR
TMPDIR=$(cd "${TMPDIR:-/tmp}" && pwd -P)
checkout=$(mktemp -d "$canonical/.claude/worktrees/release-mac-XXXXXXXX")
cleanup() {
  cd "$canonical"
  if [[ $registered == yes ]]; then
    git worktree remove --force "$checkout" >&2
  else
    rmdir "$checkout"
  fi
}
registered=no
trap cleanup EXIT
git -C "$canonical" worktree add --detach --no-checkout "$checkout" HEAD >&2
registered=yes
cd "$checkout"
if ! git cat-file -e "$sha^{commit}" 2>/dev/null; then
  # Fetch the object without changing the shared checkout or updating its refs.
  git fetch --no-tags --no-write-fetch-head origin "$sha" >&2
fi
git -c core.hooksPath=/dev/null checkout --detach "$sha" >&2
export GIT_CONFIG_GLOBAL=/dev/null
[[ $(git rev-parse HEAD) == "$sha" ]]
manifest=.config/develop-tools.json
[[ -f $manifest ]] || manifest=.develop-tools.json
cpu=$(jq -er '
  if (.platformCheck // {} | has("cpu") | not) then ""
  elif .platformCheck.cpu == "generic" then "generic"
  else error("invalid platformCheck.cpu") end
' "$manifest")
if [[ $cpu == generic ]]; then
  unset RUSTFLAGS
  printf '%s\n' 'cpu=generic' >&2
fi
workspaces=$(jq -er '.platformCheck.cargoWorkspace // "." | if type=="array" then .[] else . end' "$manifest")
setup=$(jq -r '.platformCheck.setup // empty' "$manifest")
ignored=$(jq -r '.platformCheck.runIgnored // empty' "$manifest")
target=$(rustc -vV | awk '/^host:/ {print $2}')
[[ $target == aarch64-apple-darwin ]]
stages=''
failed=0
logs=$(mktemp -d "$checkout/.release-mac-XXXXXXXX")
run_stage() {
  local workspace=$1 stage=$2 mode=$3 started elapsed result count
  shift 3
  printf 'mini preflight: %s %s\n' "$workspace" "$stage" >&2
  started=$(date +%s)
  result=0
  ("$@") 2>&1 | tee "$logs/current" >&2 || result=$?
  elapsed=$(( $(date +%s) - started ))
  case "$mode" in
    item) count=1 ;;
    nextest) count=$(awk '/Summary/ && /tests? run:/ {for (i=2;i<NF;i++) if ($i ~ /^tests?$/ && $(i+1)=="run:") n+=$(i-1)} END {print n+0}' "$logs/current") ;;
    doc) count=$(awk '/^test result:/ {for (i=2;i<=NF;i++) if ($i ~ /^(passed|failed);$/) n+=$(i-1)} END {print n+0}' "$logs/current") ;;
  esac
  stages="$stages$(jq -cn --arg workspace "$workspace" --arg name "$stage" \
    --argjson exit "$result" --argjson count "$count" --argjson seconds "$elapsed" \
    '{workspace:$workspace,name:$name,exit:$exit,count:$count,seconds:$seconds}')"$'\n'
  [[ $result == 0 ]] || failed=1
}
run_workspace() {
  local work=$1
  shift
  (cd "$checkout/$work" && "$@")
}
# Match the hosted order: pre-build first, then the declared setup and tests.
for phase in clippy build setup tests; do
  [[ $failed == 0 ]] || break
  if [[ $phase == setup ]]; then
    [[ -z $setup ]] || run_stage . setup item /bin/bash -c "$setup"
    continue
  fi
  while IFS= read -r workspace; do
    [[ $failed == 0 ]] || break
    work_dir=$(cd "$checkout/$workspace" && pwd -P)
    [[ $work_dir == "$checkout" || $work_dir == "$checkout/"* ]] || exit 1
    case "$phase" in
      clippy) run_stage "$workspace" clippy item run_workspace "$workspace" cargo clippy --workspace --all-targets --locked -- -D warnings ;;
      build) run_stage "$workspace" build item run_workspace "$workspace" cargo build --release --workspace --bins --locked ;;
      tests)
        run_stage "$workspace" nextest nextest run_workspace "$workspace" cargo nextest run --workspace --locked --no-fail-fast --test-threads 8
        if [[ $failed == 0 && -n $ignored ]]; then
          run_stage "$workspace" ignored nextest run_workspace "$workspace" cargo nextest run --workspace --locked --no-fail-fast --test-threads 8 --run-ignored only --no-tests=pass -E "$ignored"
        fi
        if [[ $failed == 0 ]]; then
          run_stage "$workspace" doc doc run_workspace "$workspace" cargo test --doc --workspace --locked -- --test-threads 8
        fi
        ;;
    esac
  done <<< "$workspaces"
done
printf '%s' "$stages" | jq -sc --arg repo "$repo" --arg sha "$sha" --arg target "$target" \
  --arg cpu "$cpu" --arg CARGO_ENCODED_RUSTFLAGS "$CARGO_ENCODED_RUSTFLAGS" --arg RUSTFLAGS "${RUSTFLAGS-}" \
  --arg CARGO_ENCODED_RUSTDOCFLAGS "$CARGO_ENCODED_RUSTDOCFLAGS" --arg RUSTDOCFLAGS "$RUSTDOCFLAGS" \
  '{repo:$repo,sha:$sha,os:"macos",target:$target,stages:.,cargo_flags:{$CARGO_ENCODED_RUSTFLAGS,$RUSTFLAGS,$CARGO_ENCODED_RUSTDOCFLAGS,$RUSTDOCFLAGS}}
    + (if $cpu == "generic" then {cpu:$cpu} else {} end)'
exit "$failed"
