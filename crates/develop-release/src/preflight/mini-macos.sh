#!/bin/bash
# The caller passes a GitHub owner/repo and a full object ID using safe characters.
set -euo pipefail
export GIT_NO_REPLACE_OBJECTS=1
base=$1
reference=$2
limit=$3
island_root=$4
repo=$5
sha=$6
[[ $limit =~ ^[0-9]+$ ]] || exit 2
[[ $repo =~ ^[a-zA-Z0-9_-]+/[a-zA-Z0-9_.-]+$ && $sha =~ ^[0-9a-f]{40}$ ]]
name=${repo#*/}
[[ $name != . && $name != .. ]]
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || {
  echo 'mini preflight requires native Darwin arm64' >&2
  exit 74
}
export PATH="$HOME/.cargo/bin:$HOME/.local/share/mise/shims:/opt/homebrew/bin:$PATH"
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-8}
export CARGO_TERM_COLOR=never
# The encoded variables take precedence over Cargo config, even when empty.
export CARGO_ENCODED_RUSTFLAGS='' RUSTFLAGS=''
export CARGO_ENCODED_RUSTDOCFLAGS='' RUSTDOCFLAGS=''
unset CARGO_TARGET_DIR CARGO_BUILD_TARGET RUSTC_WRAPPER
[[ $island_root != - ]] || island_root="$HOME/Develop"
island_root=$(cd "$island_root" && pwd -P) || exit 74
canonical=$(cd "$island_root/$name" && pwd -P) || exit 74
[[ $canonical == "$island_root/"* ]] || exit 2
origin=$(git -C "$canonical" config --get remote.origin.url) || exit 74
case "${origin%.git}" in
  "https://github.com/$repo"|"git@github.com:$repo"|"ssh://git@github.com/$repo") ;;
  *) echo 'mini canonical origin does not match the requested repo' >&2; exit 2 ;;
esac
# Files written by the check stay in its own worktree.
infra_failure() {
  jq -cn --arg repo "$repo" --arg sha "$sha" --arg infra "$1" '{repo:$repo,sha:$sha,infra:$infra}'
  exit 74
}

export TMPDIR
TMPDIR=$(cd "${TMPDIR:-/tmp}" && pwd -P) || infra_failure scratch_io
checkout=$(mktemp -d "$canonical/.claude/worktrees/release-mac-XXXXXXXX") || exit 74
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
git -C "$canonical" worktree add --detach --no-checkout "$checkout" HEAD >&2 || exit 74
registered=yes
cd "$checkout"
scratch=$(git rev-parse --path-format=absolute --git-dir) || exit 74
if [[ $base != - ]]; then
  [[ $base =~ ^[0-9a-f]{40}$ && $reference == refs/heads/* ]] || exit 2
  git check-ref-format "$reference" || exit 2
  transfer=$(mktemp -d "$scratch/release-transfer-XXXXXXXX") || exit 74
  incoming=$transfer/candidate.bundle
  head -c "$((limit + 1))" > "$incoming" || exit 74
  [[ $(wc -c < "$incoming") -le $limit ]] || exit 2
  [[ $(head -n 1 "$incoming") == '# v2 git bundle' ]] || exit 2
  [[ $(LC_ALL=C sed -n '/^$/q; /^-/s/^-\([^ ]*\).*/\1/p' "$incoming") == "$base" ]] || {
    echo 'mini bundle requires exactly the declared common ancestor' >&2
    exit 2
  }
  [[ $(git bundle list-heads "$incoming") == "$sha refs/heads/platform-check" ]] || exit 2

  # Verify the prerequisite against this host's own origin; fetching an
  # explicit ref with empty refmap cannot update canonical branch refs.
  git fetch --no-tags --refmap= origin "$reference" >&2 || exit 74
  git merge-base --is-ancestor "$base" FETCH_HEAD || exit 2
  isolated=$transfer/repo.git
  git init --bare --object-format=sha1 "$isolated" >&2 || exit 74
  objects=$(git rev-parse --path-format=absolute --git-path objects) || exit 74
  printf '%s\n' "$objects" > "$isolated/objects/info/alternates" || exit 74
  git -C "$isolated" bundle verify "$incoming" >&2 || exit 2
  git -C "$isolated" fetch --no-tags "$incoming" \
    refs/heads/platform-check:refs/heads/platform-check >&2 || exit 2
  [[ $(git -C "$isolated" rev-parse refs/heads/platform-check) == "$sha" ]] || exit 2
  git -C "$isolated" merge-base --is-ancestor "$base" "$sha" || exit 2
  git fetch --no-tags --no-write-fetch-head "$isolated" "$sha" >&2 || exit 74
elif ! git cat-file -e "$sha^{commit}" 2>/dev/null; then
  git fetch --no-tags --no-write-fetch-head origin "$sha" >&2 || exit 74
fi
git -c core.hooksPath=/dev/null checkout --detach "$sha" >&2
export GIT_CONFIG_GLOBAL=/dev/null
[[ $(git rev-parse HEAD) == "$sha" ]]
manifest=.config/develop-tools.json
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
rust_host() {
  local output
  if ! output=$(rustc -vV 2>&1); then
    printf '%s\n' "$output"
    return 1
  fi
  printf '%s\n' "$output" | awk '/^host:/ {print $2}'
}
if ! target=$(rust_host) || [[ $target != aarch64-apple-darwin ]]; then
  # Compare the candidate's failure with the host's default, outside the
  # checkout. Unrelated failures must still stop the candidate.
  host_target=$(cd / && rust_host) || :
  printf 'mini rustc: %s\n' "$target" >&2
  if [[ -n $host_target && $target == "$host_target" ]]; then
    infra_failure host_toolchain
  fi
  exit 2
fi
stages=''
failed=0
logs=$(mktemp -d "$scratch/release-mac-XXXXXXXX") || infra_failure scratch_io
run_stage() {
  local workspace=$1 stage=$2 mode=$3 started elapsed result count
  shift 3
  printf 'mini preflight: %s %s\n' "$workspace" "$stage" >&2
  started=$(date +%s)
  local -a status=(0 0)
  ("$@") 2>&1 | tee "$logs/current" >&2 || status=("${PIPESTATUS[@]}")
  result=${status[0]}
  # Only the capture process reports host I/O. Preserve a candidate failure
  # already observed independently of the capture error.
  if (( status[1] != 0 && (result == 0 || result == 141) )); then
    infra_failure scratch_io
  fi
  elapsed=$(( $(date +%s) - started ))
  count=0
  if [[ $mode == item ]]; then
    count=1
  elif (( status[1] == 0 )); then
    case "$mode" in
      nextest) count=$(awk '/Summary/ && /tests? run:/ {for (i=2;i<NF;i++) if ($i ~ /^tests?$/ && $(i+1)=="run:") n+=$(i-1)} END {print n+0}' "$logs/current") ;;
      doc) count=$(awk '/^test result:/ {for (i=2;i<=NF;i++) if ($i ~ /^(passed|failed);$/) n+=$(i-1)} END {print n+0}' "$logs/current") ;;
    esac
  fi
  stages="$stages$(jq -cn --arg workspace "$workspace" --arg name "$stage" \
    --argjson exit "$result" --argjson count "$count" --argjson seconds "$elapsed" \
    '{workspace:$workspace,name:$name,exit:$exit,count:$count,seconds:$seconds}')"$'\n'
  [[ $result == 0 ]] || failed=1
}
run_candidate() {
  local -a allowed_env=(
    HOME="$HOME" PATH="$PATH" TMPDIR="$TMPDIR"
    GIT_CONFIG_GLOBAL=/dev/null GIT_NO_REPLACE_OBJECTS=1 CARGO_BUILD_JOBS="$CARGO_BUILD_JOBS"
    CARGO_TERM_COLOR="$CARGO_TERM_COLOR" CARGO_ENCODED_RUSTFLAGS="$CARGO_ENCODED_RUSTFLAGS"
    CARGO_ENCODED_RUSTDOCFLAGS="$CARGO_ENCODED_RUSTDOCFLAGS" RUSTDOCFLAGS="$RUSTDOCFLAGS"
  )
  if [[ -n ${DEVELOP_HEAVY_CHECK_SLOT_FD-} ]]; then
    allowed_env+=(DEVELOP_HEAVY_CHECK_SLOT_FD="$DEVELOP_HEAVY_CHECK_SLOT_FD")
  fi
  if [[ -n ${NEXTEST_TEST_THREADS-} ]]; then
    allowed_env+=(NEXTEST_TEST_THREADS="$NEXTEST_TEST_THREADS")
  fi
  if [[ -n ${DEVELOP_TEST_WORKERS-} ]]; then
    allowed_env+=(DEVELOP_TEST_WORKERS="$DEVELOP_TEST_WORKERS")
  fi
  env -i "${allowed_env[@]}" "$@"
}
run_workspace() {
  local work=$1
  shift
  (cd "$checkout/$work" && run_candidate "$@")
}
probe_cargo() {
  local workspace=$1 candidate_diagnostic host_diagnostic
  if candidate_diagnostic=$(run_workspace "$workspace" cargo --version 2>&1); then
    return
  fi
  # A working candidate pin does not require a default host toolchain. A
  # candidate-specific error stays with its actual Cargo stage.
  if ! host_diagnostic=$(cd / && run_candidate cargo --version 2>&1) &&
    [[ -n $host_diagnostic && $candidate_diagnostic == "$host_diagnostic" ]]; then
    printf '%s\n' "$host_diagnostic" >&2
    infra_failure host_toolchain
  fi
}
prepare_bun() {
  local version
  GITHUB_OUTPUT="$logs/bun-version" /bin/bash -c __BUN_VERSION_RESOLVER__ || return
  IFS= read -r version < "$logs/bun-version" || return
  version=${version#version=}
  # Install only the resolved tool, without evaluating the candidate's mise config.
  run_candidate mise -C / install "bun@$version" >&2 || return
  run_candidate mise -C / where "bun@$version" > "$logs/bun-install"
}
if jq -e '.platformCheck.bun == true' "$manifest" >/dev/null; then
  run_stage . bun item prepare_bun
  if [[ $failed == 0 ]]; then
    IFS= read -r bun_install < "$logs/bun-install" || infra_failure scratch_io
    export PATH="$bun_install/bin:$PATH"
  fi
fi
# Match the hosted order: tool preparation, pre-build, then setup and tests.
if [[ $failed == 0 ]] && jq -e '.platformCheck.command != null' "$manifest" >/dev/null; then
  jq -j '.platformCheck.command[] | ., "\u0000"' "$manifest" > "$logs/command" || exit 2
  command_argv=()
  while IFS= read -r -d '' arg; do command_argv+=("$arg"); done < "$logs/command"
  [[ ${#command_argv[@]} -gt 0 ]] || exit 2
  [[ -z $setup ]] || run_stage . setup item run_candidate /bin/bash -c "$setup"
  [[ $failed != 0 ]] || run_stage . command item run_candidate "${command_argv[@]}"
else
for phase in clippy build setup tests; do
  [[ $failed == 0 ]] || break
  if [[ $phase == setup ]]; then
    [[ -z $setup ]] || run_stage . setup item run_candidate /bin/bash -c "$setup"
    continue
  fi
  while IFS= read -r workspace; do
    [[ $failed == 0 ]] || break
    work_dir=$(cd "$checkout/$workspace" && pwd -P)
    [[ $work_dir == "$checkout" || $work_dir == "$checkout/"* ]] || exit 1
    case "$phase" in
      clippy)
        probe_cargo "$workspace"
        run_stage "$workspace" clippy item run_workspace "$workspace" cargo clippy --workspace --all-targets --locked -- -D warnings
        ;;
      build) run_stage "$workspace" build item run_workspace "$workspace" cargo build --release --workspace --bins --locked ;;
      tests)
        test_threads=${NEXTEST_TEST_THREADS:-8}
        run_stage "$workspace" nextest nextest run_workspace "$workspace" cargo nextest run --workspace --locked --no-fail-fast --test-threads "$test_threads"
        if [[ $failed == 0 && -n $ignored ]]; then
          run_stage "$workspace" ignored nextest run_workspace "$workspace" cargo nextest run --workspace --locked --no-fail-fast --test-threads "$test_threads" --run-ignored only --no-tests=pass -E "$ignored"
        fi
        if [[ $failed == 0 ]]; then
          run_stage "$workspace" doc doc run_workspace "$workspace" cargo test --doc --workspace --locked -- --test-threads "$test_threads"
        fi
        ;;
    esac
  done <<< "$workspaces"
done
fi
printf '%s' "$stages" | jq -sc --arg repo "$repo" --arg sha "$sha" --arg target "$target" \
  --arg cpu "$cpu" --arg CARGO_ENCODED_RUSTFLAGS "$CARGO_ENCODED_RUSTFLAGS" --arg RUSTFLAGS "${RUSTFLAGS-}" \
  --arg CARGO_ENCODED_RUSTDOCFLAGS "$CARGO_ENCODED_RUSTDOCFLAGS" --arg RUSTDOCFLAGS "$RUSTDOCFLAGS" \
  '{repo:$repo,sha:$sha,os:"macos",arch:"arm64",target:$target,stages:.,cargo_flags:{$CARGO_ENCODED_RUSTFLAGS,$RUSTFLAGS,$CARGO_ENCODED_RUSTDOCFLAGS,$RUSTDOCFLAGS}}
    + (if $cpu == "generic" then {cpu:$cpu} else {} end)'
exit "$failed"
