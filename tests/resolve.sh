#!/bin/sh
set -u

resolver=${RESOLVER_UNDER_TEST:-$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)/resolve}
test_shell=${TEST_SHELL:-/bin/sh}
target=x86_64-unknown-linux-gnu
binary=develop-docs-check
version=0.1.0
other_version=0.2.0
asset=develop-tools-v$version-$target.tar.gz
root=$(mktemp -d "${TMPDIR:-/tmp}/develop-meta-resolve-test.XXXXXXXX") || exit 1
trap 'cleanup' 0

finish_lock_owner() {
  [ -n "${lock_parent_pid:-}" ] || return 0
  if [ "${lock_owner_resumed:-0}" -eq 0 ] && [ -s "$lock_owner_file" ]; then
    kill -CONT "$(cat "$lock_owner_file")" 2>/dev/null || :
  fi
  kill -CONT "$lock_parent_pid" 2>/dev/null || :
  wait "$lock_parent_pid" 2>/dev/null || :
  lock_parent_pid=
}

cleanup() {
  finish_lock_owner
  if [ -n "${server_pid:-}" ]; then
    kill "$server_pid" 2>/dev/null || :
    wait "$server_pid" 2>/dev/null || :
  fi
  for case_dir in "$root"/*; do
    [ -d "$case_dir" ] || continue
    rm -f "$case_dir"/repo/.develop-tools.json "$case_dir"/repo/.develop-tools-next.json \
      "$case_dir"/repo/.develop-tools-original.json "$case_dir"/repo/.config/develop-tools.json \
      "$case_dir"/releases/* "$case_dir"/payload/* \
      "$case_dir"/fakebin/* "$case_dir"/restricted/* "$case_dir"/local/* \
      "$case_dir"/cache/develop-tools/$version/$target/* \
      "$case_dir"/cache/develop-tools/$version/$target/.sha256 \
      "$case_dir"/cache/develop-tools/$version/$target/.binaries \
      "$case_dir"/cache/develop-tools/$other_version/$target/* \
      "$case_dir"/cache/develop-tools/$other_version/$target/.sha256 \
      "$case_dir"/cache/develop-tools/$other_version/$target/.binaries \
      "$case_dir"/cache/develop-tools/.manifest-$target-* \
      "$case_dir"/cache/develop-tools/$version/$target.lock/pid \
      "$case_dir"/state/mise/tracked-configs/* \
      "$case_dir"/curl.log "$case_dir"/tar.log "$case_dir"/run.log "$case_dir"/attempts \
      "$case_dir"/auth-http.server.ts "$case_dir"/server.log "$case_dir"/port "$case_dir"/leak \
      "$case_dir"/stdout "$case_dir"/stdout.* "$case_dir"/stderr "$case_dir"/stderr.* \
      "$case_dir"/jq.log "$case_dir"/snapshot.log
    rmdir "$case_dir"/cache/develop-tools/$version/$target.lock.reap \
      "$case_dir"/cache/develop-tools/$version/$target.lock \
      "$case_dir"/cache/develop-tools/$version/$target \
      "$case_dir"/cache/develop-tools/$other_version/$target \
      "$case_dir"/cache/develop-tools/$other_version \
      "$case_dir"/cache/develop-tools/$version \
      "$case_dir"/cache/develop-tools "$case_dir"/cache \
      "$case_dir"/repo/.config "$case_dir"/repo "$case_dir"/releases "$case_dir"/payload \
      "$case_dir"/fakebin "$case_dir"/restricted "$case_dir"/local \
      "$case_dir"/state/mise/tracked-configs "$case_dir"/state/mise "$case_dir"/state \
      "$case_dir"/home "$case_dir" 2>/dev/null || :
  done
  rmdir "$root" 2>/dev/null || :
}

fail_test() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
assert_contains() { case "$1" in *"$2"*) ;; *) fail_test "expected '$2' in '$1'" ;; esac; }
real_command() {
  old_ifs=$IFS
  IFS=:
  for path_dir in $PATH; do
    case "$path_dir" in */mise/shims) continue ;; esac
    if [ -x "$path_dir/$1" ]; then
      printf '%s\n' "$path_dir/$1"
      IFS=$old_ifs
      return 0
    fi
  done
  IFS=$old_ifs
  return 1
}

# Run jq directly so its launcher does not write into the resolver's fixture cache.
FIXTURE_JQ=$(real_command jq) || fail_test 'jq executable is required'
export FIXTURE_JQ

pack_payload() {
  [ "$#" -gt 0 ] || set -- "$binary"
  tar -czf "$case_dir/releases/$asset" -C "$case_dir/payload" "$@" || exit 1
  if command -v sha256sum >/dev/null 2>&1; then
    digest=$(sha256sum "$case_dir/releases/$asset" | awk '{print $1}')
  else
    digest=$(shasum -a 256 "$case_dir/releases/$asset" | awk '{print $1}')
  fi
  printf '%s  %s\n' "$digest" "$asset" > "$case_dir/releases/SHA256SUMS"
  mkdir -p "$case_dir/repo/.config"
  printf '{"version":"%s","sha256":{"%s":"%s"}}\n' "$version" "$target" "$digest" > "$case_dir/repo/.config/develop-tools.json"
}

fixture() {
  case_dir=$root/$1
  mkdir -p "$case_dir/repo" "$case_dir/releases" "$case_dir/payload" \
    "$case_dir/fakebin" "$case_dir/cache" "$case_dir/home" || exit 1
  printf '#!/bin/sh\nprintf "ran:%%s\\n" "$*"\n' > "$case_dir/payload/$binary"
  chmod +x "$case_dir/payload/$binary"
  pack_payload
  cat > "$case_dir/fakebin/jq" <<'EOF'
#!/bin/sh
exec "$FIXTURE_JQ" "$@"
EOF
  cat > "$case_dir/fakebin/curl" <<'EOF'
#!/bin/sh
if [ "$1" = --help ]; then printf '%s\n' '--retry-all-errors'; exit 0; fi
safe_args=
skip=0
header=
for arg do
  # The header value must never reach curl as a command-line argument.
  case "$arg" in
    Authorization:*|*fake-github-token*|*fake-gh-token*|*fake-token*)
      printf '%s\n' 'Authorization was passed in argv' >&2
      exit 70 ;;
  esac
  if [ "$skip" -eq 1 ]; then
    if [ "$arg" = @- ]; then IFS= read -r header || exit 71; fi
    skip=0
    continue
  fi
  case "$arg" in
    -H|--header) safe_args="$safe_args $arg [redacted]"; skip=1 ;;
    *) safe_args="$safe_args $arg" ;;
  esac
done
printf '%s\n' "$safe_args" >> "$CURL_LOG"
if [ "${FAKE_HTTP_STATUS:-}" = 401 ]; then printf '401'; exit 22; fi
if [ "${EXPECT_TOKEN+x}" = x ]; then
  if [ -n "$EXPECT_TOKEN" ]; then
    [ "$header" = "Authorization: Bearer $EXPECT_TOKEN" ] || exit 71
  else
    [ -z "$header" ] || exit 72
  fi
else
  [ -z "$header" ] || exit 72
fi
[ "${CURL_FAIL:-0}" = 0 ] || exit 22
[ "${CURL_DELAY:-0}" = 0 ] || /bin/sleep "$CURL_DELAY"
out=
prev=
for arg do
  case "$prev" in -o) out=$arg; prev=; continue ;; esac
  case "$arg" in -o) prev=-o ;; *) url=$arg ;; esac
done
case "$url" in
  */releases/tags/*)
    case "${FAKE_ASSETS:-unique}" in
      duplicate) printf '{"assets":[{"name":"%s","id":11},{"name":"%s","id":12}]}' "$asset" "$asset" > "$out" ;;
      missing) printf '{"assets":[]}' > "$out" ;;
      *) printf '{"assets":[{"name":"%s","id":11},{"name":"SHA256SUMS","id":12}]}' "$asset" > "$out" ;;
    esac
    exit 0 ;;
  */releases/assets/11) cp "$RELEASES/$asset" "$out"; exit $? ;;
  */releases/assets/12) cp "$RELEASES/SHA256SUMS" "$out"; exit $? ;;
esac
cp "$RELEASES/${url##*/}" "$out"
EOF
  cat > "$case_dir/fakebin/uname" <<'EOF'
#!/bin/sh
case "$1" in -s) echo "${FAKE_OS:-Linux}" ;; -m) echo "${FAKE_ARCH:-x86_64}" ;; esac
EOF
  printf '#!/bin/sh\n/bin/sleep 0.02\n' > "$case_dir/fakebin/sleep"
  chmod +x "$case_dir/fakebin"/*
}

run_resolver() {
  mode=$1
  shift
  (cd "$case_dir/repo" || exit 1
    unset DEVELOP_TOOLS_BIN_DIR
    if [ "${LOCAL_BIN+x}" = x ]; then
      DEVELOP_TOOLS_BIN_DIR=$LOCAL_BIN
      export DEVELOP_TOOLS_BIN_DIR
    fi
    PATH="${RUN_PATH:-$case_dir/fakebin:$PATH}" XDG_CACHE_HOME="$case_dir/cache" \
    XDG_STATE_HOME="$case_dir/state" \
    RUN_LOG="$case_dir/run.log" HOME="$case_dir/home" RELEASES="$case_dir/releases" \
    CURL_LOG="$case_dir/curl.log" JQ_LOG="$case_dir/jq.log" \
    SNAPSHOT_LOG="$case_dir/snapshot.log" CURL_FAIL="${CURL_FAIL:-0}" \
    CURL_DELAY="${CURL_DELAY:-0}" FAKE_ASSETS="${FAKE_ASSETS:-unique}" asset="$asset" FAKE_OS="${FAKE_OS:-Linux}" \
    GITHUB_TOKEN="${TEST_GITHUB_TOKEN:-}" GH_TOKEN="${TEST_GH_TOKEN:-}" \
    EXPECT_TOKEN="${EXPECT_TOKEN:-}" \
    TEST_SERVER_PORT="${TEST_SERVER_PORT:-}" SERVER_DIR="$case_dir" REAL_CURL="${REAL_CURL:-}" \
    FAKE_HTTP_STATUS="${FAKE_HTTP_STATUS:-}" \
    FAKE_ARCH="${FAKE_ARCH:-x86_64}" \
    "$test_shell" "$resolver" "$mode" "$binary" "$@") \
    > "$case_dir/stdout${RESOLVER_OUTPUT_SUFFIX:-}" 2> "$case_dir/stderr${RESOLVER_OUTPUT_SUFFIX:-}"
  result=$?
  return "$result"
}

run_bin_dir() {
  mode=$1
  (cd "$case_dir/repo" || exit 1
    unset DEVELOP_TOOLS_BIN_DIR
    PATH="${RUN_PATH:-$case_dir/fakebin:$PATH}" XDG_CACHE_HOME="$case_dir/cache" \
    XDG_STATE_HOME="$case_dir/state" \
    RUN_LOG="$case_dir/run.log" HOME="$case_dir/home" RELEASES="$case_dir/releases" \
    CURL_LOG="$case_dir/curl.log" CURL_FAIL="${CURL_FAIL:-0}" \
    CURL_DELAY="${CURL_DELAY:-0}" FAKE_ASSETS="${FAKE_ASSETS:-unique}" asset="$asset" FAKE_OS="${FAKE_OS:-Linux}" \
    GITHUB_TOKEN="${TEST_GITHUB_TOKEN:-}" GH_TOKEN="${TEST_GH_TOKEN:-}" \
    EXPECT_TOKEN="${EXPECT_TOKEN:-}" \
    TEST_SERVER_PORT="${TEST_SERVER_PORT:-}" SERVER_DIR="$case_dir" REAL_CURL="${REAL_CURL:-}" \
    FAKE_HTTP_STATUS="${FAKE_HTTP_STATUS:-}" \
    FAKE_ARCH="${FAKE_ARCH:-x86_64}" \
    "$test_shell" "$resolver" bin-dir "$mode") \
    > "$case_dir/stdout" 2> "$case_dir/stderr"
  result=$?
  return "$result"
}

# Regression tests exercise the HTTP fixture without running the unrelated resolver cases.
if [ "${1:-}" != --auth-http-only ]; then
# run-heavy-check の payload 境界: resolver は先頭の -- も空引数も保持する。
binary=run-heavy-check
fixture heavy_transparency
cat > "$case_dir/payload/$binary" <<'EOF'
#!/bin/sh
printf 'started\n' > "$RUN_LOG"
for arg do printf '<%s>\n' "$arg"; done
cat
exit 37
EOF
pack_payload
printf '\000\377input\n' > "$case_dir/snapshot.log"
run_resolver ci -- command 'arg with space' '' -- < "$case_dir/snapshot.log"
[ "$result" -eq 37 ] || fail_test "resolver changed payload exit code ($result): $(cat "$case_dir/stderr")"
printf '<-->\n<command>\n<arg with space>\n<>\n<-->\n\000\377input\n' > "$case_dir/run.log"
cmp "$case_dir/run.log" "$case_dir/stdout" || fail_test 'resolver changed argv or binary stdin'
printf 'ok: run-heavy-check argv, stdin and exit code are transparent\n'

for failure in digest unpublished missing_binary; do
  fixture "heavy_$failure"
  cat > "$case_dir/payload/$binary" <<'EOF'
#!/bin/sh
printf 'started\n' > "$RUN_LOG"
EOF
  pack_payload
  case "$failure" in
    digest) printf '{"version":"%s","sha256":{"%s":"%064d"}}\n' "$version" "$target" 0 > "$case_dir/repo/.config/develop-tools.json" ;;
    unpublished) CURL_FAIL=1 ;;
    missing_binary)
      # 公開された旧版を模した、有効な digest だが runner を持たない archive。
      mv "$case_dir/payload/$binary" "$case_dir/payload/old-tool"
      pack_payload old-tool
      ;;
  esac
  run_resolver ci -- command
  unset CURL_FAIL
  [ "$result" -ne 0 ] || fail_test "$failure unexpectedly succeeded"
  [ ! -e "$case_dir/run.log" ] || fail_test "$failure started the payload"
done
printf 'ok: unavailable run-heavy-check never starts payload\n'
binary=develop-docs-check

# A killed resolver leaves this directory behind. The next invocation must reclaim it.
fixture stale_lock
lock=$case_dir/cache/develop-tools/$version/$target.lock
mkdir -p "$lock"
printf '99999999\n' > "$lock/pid"
run_resolver ci arg
[ "$result" -eq 0 ] || fail_test "stale lock was not reclaimed: $(cat "$case_dir/stderr")"
assert_contains "$(cat "$case_dir/stdout")" 'ran:arg'
printf 'ok: stale lock recovery (%s)\n' "$test_shell"

fixture empty_lock
lock=$case_dir/cache/develop-tools/$version/$target.lock
mkdir -p "$lock"
touch -t 200001010000 "$lock"
run_resolver ci
[ "$result" -eq 0 ] || fail_test "old empty lock was not reclaimed: $(cat "$case_dir/stderr")"
printf 'ok: old empty lock recovery\n'

fixture incomplete_lock
lock=$case_dir/cache/develop-tools/$version/$target.lock
mkdir -p "$lock"
: > "$lock/pid"
touch -t 200001010000 "$lock"
run_resolver ci
[ "$result" -eq 0 ] || fail_test "old incomplete lock was not reclaimed: $(cat "$case_dir/stderr")"
printf 'ok: old incomplete lock recovery\n'

fixture live_lock
lock=$case_dir/cache/develop-tools/$version/$target.lock
mkdir -p "$lock"
printf '%s\n' "$$" > "$lock/pid"
run_resolver pre-commit
[ "$result" -eq 0 ] || fail_test 'pre-commit failed on live lock timeout'
assert_contains "$(cat "$case_dir/stderr")" '取得できません'
run_resolver ci
[ "$result" -ne 0 ] || fail_test 'ci passed on live lock timeout'
assert_contains "$(cat "$case_dir/stderr")" '取得できません'
printf 'ok: lock timeout modes\n'

wait_for_process_state() {
  state_deadline=$(( $(date +%s) + 5 ))
  while [ "$(date +%s)" -lt "$state_deadline" ]; do
    process_state=$(LC_ALL=C ps -o stat= -p "$1" 2>/dev/null) || return 1
    case "$process_state" in "$2"*) return 0 ;; esac
    /bin/sleep 0.02
  done
  return 1
}

case "$(uname -s)" in
  Darwin|Linux)
    fixture zombie_lock
    lock=$case_dir/cache/develop-tools/$version/$target.lock
    mkdir -p "$lock"
    lock_owner_file=$case_dir/fakebin/lock-owner
    # Stop the parent before letting its stopped child exit, so it cannot reap it.
    sh -c '
      sh -c '"'"'kill -STOP "$$"; exit 0'"'"' &
      printf "%s\n" "$!" > "$1"
      kill -STOP "$$"
      wait "$!"
    ' lock-parent "$lock_owner_file" &
    lock_parent_pid=$!
    lock_owner_resumed=0
    wait_for_process_state "$lock_parent_pid" T || fail_test 'fixture parent did not stop'
    lock_owner_pid=$(cat "$lock_owner_file")
    wait_for_process_state "$lock_owner_pid" T || fail_test 'fixture lock owner did not stop'
    printf '%s\n' "$lock_owner_pid" > "$lock/pid"

    run_resolver ci
    [ "$result" -ne 0 ] || fail_test 'stopped lock owner was treated as stale'
    assert_contains "$(cat "$case_dir/stderr")" 'cache の待機が時間切れです'
    [ "$(cat "$lock/pid")" = "$lock_owner_pid" ] || fail_test 'stopped owner lock was changed'

    kill -CONT "$lock_owner_pid" || fail_test 'could not resume fixture lock owner'
    lock_owner_resumed=1
    wait_for_process_state "$lock_owner_pid" Z || fail_test 'fixture lock owner did not become a zombie'
    kill -0 "$lock_owner_pid" || fail_test 'fixture zombie PID did not survive kill -0'

    # Unsupported ps options must preserve the existing kill -0 behavior.
    printf '#!/bin/sh\nexit 1\n' > "$case_dir/fakebin/ps"
    chmod +x "$case_dir/fakebin/ps"
    run_resolver ci
    [ "$result" -ne 0 ] || fail_test 'unavailable ps caused a lock to be reclaimed'
    assert_contains "$(cat "$case_dir/stderr")" 'cache の待機が時間切れです'
    [ "$(cat "$lock/pid")" = "$lock_owner_pid" ] || fail_test 'lock changed when ps was unavailable'
    rm -f "$case_dir/fakebin/ps"

    run_resolver ci arg
    [ "$result" -eq 0 ] || fail_test "zombie lock was not reclaimed: $(cat "$case_dir/stderr")"
    assert_contains "$(cat "$case_dir/stdout")" 'ran:arg'
    [ ! -d "$lock" ] || fail_test 'zombie lock directory remained'
    finish_lock_owner
    printf 'ok: stopped and unobservable owners are kept and zombie locks are reclaimed\n'
    ;;
esac


for format in text binary; do
  fixture "sums_$format"
  if [ "$format" = binary ]; then
    printf '%s *%s\n' "$digest" "$asset" > "$case_dir/releases/SHA256SUMS"
  fi
  run_resolver ci 'arg with space'
  [ "$result" -eq 0 ] || fail_test "SHA256SUMS $format was rejected: $(cat "$case_dir/stderr")"
  assert_contains "$(cat "$case_dir/stdout")" 'ran:arg with space'
  assert_contains "$(cat "$case_dir/curl.log")" '--retry 3 --retry-all-errors --connect-timeout 5 --max-time 30'
done
printf 'ok: SHA256SUMS formats and curl options\n'

fixture bin_dir
cp "$case_dir/payload/$binary" "$case_dir/payload/another-tool"
pack_payload "$binary" another-tool
run_bin_dir ci
[ "$result" -eq 0 ] || fail_test "bin-dir download failed: $(cat "$case_dir/stderr")"
[ "$(cat "$case_dir/stdout")" = "$case_dir/cache/develop-tools/$version/$target" ] || fail_test 'bin-dir returned an unexpected path'
run_bin_dir ci
[ "$result" -eq 0 ] || fail_test "bin-dir cache hit failed: $(cat "$case_dir/stderr")"
[ "$(wc -l < "$case_dir/curl.log")" -eq 2 ] || fail_test 'bin-dir fetched the cache twice'
[ "$(cat "$case_dir/stdout")" = "$case_dir/cache/develop-tools/$version/$target" ] || fail_test 'bin-dir cache hit returned an unexpected path'
printf 'ok: verified bin-dir output without executing a tool\n'

cache_dir=$(cat "$case_dir/stdout")
rm "$cache_dir/another-tool"
run_bin_dir ci
[ "$result" -eq 0 ] || fail_test "bin-dir cache repair failed: $(cat "$case_dir/stderr")"
[ "$(cat "$case_dir/stdout")" = "$cache_dir" ] || fail_test 'bin-dir repair returned an unexpected path'
[ -x "$cache_dir/another-tool" ] || fail_test 'bin-dir returned a cache with a missing executable'
[ "$(wc -l < "$case_dir/curl.log")" -eq 4 ] || fail_test 'bin-dir did not fetch the missing executable'
printf 'ok: bin-dir repairs an incomplete cache\n'

fixture replace_cache
cache_dir=$case_dir/cache/develop-tools/$version/$target
mkdir -p "$cache_dir"
printf 'old\n' > "$cache_dir/$binary"
printf 'stale\n' > "$cache_dir/.sha256"
run_resolver ci
[ "$result" -eq 0 ] || fail_test "cache replacement failed: $(cat "$case_dir/stderr")"
assert_contains "$(cat "$case_dir/stdout")" 'ran:'
[ "$(cat "$cache_dir/.sha256")" = "$digest" ] || fail_test 'cache marker was not replaced'
printf 'ok: stale cache replacement\n'

fixture missing_cached_binary
cache_dir=$case_dir/cache/develop-tools/$version/$target
mkdir -p "$cache_dir"
printf '%s\n' "$digest" > "$cache_dir/.sha256"
run_resolver ci recovered
[ "$result" -eq 0 ] || fail_test "missing cached binary was not fetched: $(cat "$case_dir/stderr")"
assert_contains "$(cat "$case_dir/stdout")" 'ran:recovered'
[ "$(wc -l < "$case_dir/curl.log")" -eq 2 ] || fail_test 'missing cached binary did not trigger a fetch'
printf 'ok: missing cached binary is fetched again\n'

for absent in jq curl tar digest; do
  fixture "missing_$absent"
  mkdir "$case_dir/restricted"
  for required in uname mkdir mktemp cat cp tr date stat sleep rm rmdir mv awk; do
    if [ "$required" = uname ]; then
      ln -s "$case_dir/fakebin/uname" "$case_dir/restricted/uname"
    else
      ln -s "$(real_command "$required")" "$case_dir/restricted/$required"
    fi
  done
  [ "$absent" = jq ] || ln -s "$FIXTURE_JQ" "$case_dir/restricted/jq"
  [ "$absent" = curl ] || ln -s "$case_dir/fakebin/curl" "$case_dir/restricted/curl"
  [ "$absent" = tar ] || ln -s "$(real_command tar)" "$case_dir/restricted/tar"
  if [ "$absent" != digest ]; then
    if command -v sha256sum >/dev/null 2>&1; then
      ln -s "$(real_command sha256sum)" "$case_dir/restricted/sha256sum"
    else
      ln -s "$(real_command shasum)" "$case_dir/restricted/shasum"
    fi
  fi
  RUN_PATH=$case_dir/restricted
  run_resolver ci
  unset RUN_PATH
  [ "$result" -ne 0 ] || fail_test "missing $absent unexpectedly passed"
  case "$absent" in digest) expected='sha256sum または shasum' ;; *) expected="$absent" ;; esac
  assert_contains "$(cat "$case_dir/stderr")" "$expected"
done
printf 'ok: missing commands named\n'

fixture manifest_aba
cp "$case_dir/repo/.config/develop-tools.json" "$case_dir/repo/.develop-tools-original.json"
printf '{"version":"%s","sha256":{"%s":"%064d"}}\n' "$other_version" "$target" 0 > "$case_dir/repo/.develop-tools-next.json"
if command -v sha256sum >/dev/null 2>&1; then
  original_digest=$(sha256sum "$case_dir/repo/.config/develop-tools.json" | awk '{print $1}')
else
  original_digest=$(shasum -a 256 "$case_dir/repo/.config/develop-tools.json" | awk '{print $1}')
fi
for cache_version in "$version" "$other_version"; do
  cache_dir=$case_dir/cache/develop-tools/$cache_version/$target
  mkdir -p "$cache_dir"
  cp "$case_dir/payload/$binary" "$cache_dir/$binary"
  printf '%s\n' "$digest" > "$cache_dir/.sha256"
done
# Each jq call changes the source manifest before forwarding its original arguments.
# shellcheck disable=SC2016
printf '#!/bin/sh\nif [ ! -e "$JQ_LOG" ]; then\n  cp .develop-tools-next.json .config/develop-tools.json\nelse\n  cp .develop-tools-original.json .config/develop-tools.json\nfi\nprintf "jq\\n" >> "$JQ_LOG"\nfor arg do snapshot=$arg; done\nprintf "%%s\\n" "$snapshot" >> "$SNAPSHOT_LOG"\nexec "$FIXTURE_JQ" "$@"\n' > "$case_dir/fakebin/jq"
chmod +x "$case_dir/fakebin/jq"
run_resolver ci aba
[ "$result" -eq 0 ] || fail_test "manifest ABA setup failed: $(cat "$case_dir/stderr")"
[ "$(wc -l < "$case_dir/jq.log")" -eq 2 ] || fail_test 'manifest ABA did not call jq twice'
read -r snapshot_path < "$case_dir/snapshot.log"
[ "$(wc -l < "$case_dir/snapshot.log")" -eq 2 ] || fail_test 'manifest ABA did not record both jq sources'
[ "$(sed -n '2p' "$case_dir/snapshot.log")" = "$snapshot_path" ] || fail_test 'manifest ABA used different jq sources'
[ ! -e "$snapshot_path" ] || fail_test 'manifest snapshot survived the resolver'
[ "$(cat "$case_dir/repo/.config/develop-tools.json")" = "$(cat "$case_dir/repo/.develop-tools-original.json")" ] || fail_test 'manifest ABA did not restore the source'
index=$case_dir/cache/develop-tools/.manifest-$target-$original_digest
[ "$(cat "$index")" = "$original_digest $version $digest" ] || fail_test 'manifest ABA mixed the index with another version'
printf 'ok: manifest ABA keeps digest and jq values on one snapshot\n'

fixture manifest_race
cp "$case_dir/repo/.config/develop-tools.json" "$case_dir/repo/.develop-tools-next.json"
printf '{"version":"%s","sha256":{"%s":"%064d"}}\n' "$version" "$target" 0 > "$case_dir/repo/.config/develop-tools.json"
cache_dir=$case_dir/cache/develop-tools/$version/$target
mkdir -p "$cache_dir"
cp "$case_dir/payload/$binary" "$cache_dir/$binary"
printf '%s\n' "$digest" > "$cache_dir/.sha256"
# The first jq invocation replaces the manifest before reading it.
# shellcheck disable=SC2016
printf '#!/bin/sh\nif [ ! -e "$JQ_LOG" ]; then\n  cp .develop-tools-next.json .config/develop-tools.json\nfi\nprintf "jq\\n" >> "$JQ_LOG"\nexec "$FIXTURE_JQ" "$@"\n' > "$case_dir/fakebin/jq"
chmod +x "$case_dir/fakebin/jq"
run_resolver ci raced
[ "$result" -ne 0 ] || fail_test 'manifest replacement escaped the snapshot check'
assert_contains "$(cat "$case_dir/stderr")" 'sha256 が一致しません'
[ "$(wc -l < "$case_dir/jq.log")" -eq 2 ] || fail_test 'manifest race did not call jq twice'
for index in "$case_dir"/cache/develop-tools/.manifest-"$target"-*; do
  [ ! -e "$index" ] || fail_test 'manifest race wrote an index for stale bytes'
done
printf '{"version":"%s","sha256":{"%s":"%064d"}}\n' "$version" "$target" 0 > "$case_dir/repo/.config/develop-tools.json"
run_resolver ci stale
[ "$result" -ne 0 ] || fail_test 'restored manifest executed a binary with a different digest'
assert_contains "$(cat "$case_dir/stderr")" 'sha256 が一致しません'
printf 'ok: manifest replacement during jq leaves no stale index\n'

fixture cache_hit
run_resolver ci first
[ "$result" -eq 0 ] || fail_test 'initial cache install failed'
if command -v sha256sum >/dev/null 2>&1; then
  manifest_digest=$(sha256sum "$case_dir/repo/.config/develop-tools.json" | awk '{print $1}')
else
  manifest_digest=$(shasum -a 256 "$case_dir/repo/.config/develop-tools.json" | awk '{print $1}')
fi
index=$case_dir/cache/develop-tools/.manifest-$target-$manifest_digest
[ -f "$index" ] || fail_test 'verified cache did not write a manifest index'
# The generated script reads JQ_LOG and forwards its arguments.
# shellcheck disable=SC2016
printf '#!/bin/sh\nprintf "jq\\n" >> "$JQ_LOG"\nexec "$FIXTURE_JQ" "$@"\n' > "$case_dir/fakebin/jq"
chmod +x "$case_dir/fakebin/jq"
run_resolver ci second
[ "$result" -eq 0 ] || fail_test 'cache hit failed'
[ "$(wc -l < "$case_dir/curl.log")" -eq 2 ] || fail_test 'cache hit fetched again'
[ ! -e "$case_dir/jq.log" ] || fail_test 'manifest index hit called jq'
assert_contains "$(cat "$case_dir/stdout")" 'ran:second'
cp "$case_dir/repo/.config/develop-tools.json" "$case_dir/repo/.develop-tools-next.json"
printf '{ "version":"%s", "sha256":{"%s":"%s"}}\n' "$version" "$target" "$digest" > "$case_dir/repo/.config/develop-tools.json"
run_resolver ci rewritten
[ "$result" -eq 0 ] || fail_test 'rewritten manifest with the same digest was rejected'
[ "$(wc -l < "$case_dir/jq.log")" -eq 2 ] || fail_test 'changed manifest did not call jq'
[ "$(wc -l < "$case_dir/curl.log")" -eq 2 ] || fail_test 'same verified digest fetched again'
run_resolver ci rewritten_again
[ "$result" -eq 0 ] || fail_test 'rewritten manifest missed its index'
[ "$(wc -l < "$case_dir/jq.log")" -eq 2 ] || fail_test 'rewritten manifest called jq twice'
cp "$case_dir/repo/.develop-tools-next.json" "$case_dir/repo/.config/develop-tools.json"
run_resolver ci restored
[ "$result" -eq 0 ] || fail_test 'restored manifest was rejected'
[ "$(wc -l < "$case_dir/jq.log")" -eq 2 ] || fail_test 'restored manifest missed its index'
printf '{"version":"%s","sha256":{"%s":"%064d"}}\n' "$version" "$target" 0 > "$case_dir/repo/.config/develop-tools.json"
run_resolver ci
[ "$result" -ne 0 ] || fail_test 'changed manifest digest was accepted'
[ "$(wc -l < "$case_dir/jq.log")" -eq 4 ] || fail_test 'changed digest did not return to jq'
[ "$(wc -l < "$case_dir/curl.log")" -eq 4 ] || fail_test 'changed digest did not return to download'
assert_contains "$(cat "$case_dir/stderr")" 'sha256 が一致しません'
[ "$(cat "$case_dir/cache/develop-tools/$version/$target/.sha256")" = "$digest" ] || fail_test 'mismatch replaced verified cache'
printf 'ok: manifest index hit and changed manifest fallback\n'

for mismatch in manifest sums; do
  fixture "mismatch_$mismatch"
  if [ "$mismatch" = manifest ]; then
    printf '{"version":"%s","sha256":{"%s":"%064d"}}\n' "$version" "$target" 0 > "$case_dir/repo/.config/develop-tools.json"
  else
    printf '%064d  %s\n' 0 "$asset" > "$case_dir/releases/SHA256SUMS"
  fi
  run_resolver pre-commit
  [ "$result" -ne 0 ] || fail_test "$mismatch digest was accepted"
  assert_contains "$(cat "$case_dir/stderr")" 'sha256 が一致しません'
  [ ! -e "$case_dir/cache/develop-tools/$version/$target" ] || fail_test 'mismatched asset was extracted'
done
printf 'ok: both digest checks fail closed\n'

for mode_name in pre-commit ci pre-push release; do
  fixture "download_$mode_name"
  CURL_FAIL=1
  run_resolver "$mode_name"
  unset CURL_FAIL
  if [ "$mode_name" = pre-commit ]; then
    [ "$result" -eq 0 ] || fail_test 'pre-commit download failure was fatal'
  else
    [ "$result" -ne 0 ] || fail_test "$mode_name download failure passed"
  fi
  assert_contains "$(cat "$case_dir/stderr")" '取得できません'
done
printf 'ok: download failure modes\n'

fixture manifest_new_only
run_resolver ci
[ "$result" -eq 0 ] || fail_test "new-only manifest failed: $(cat "$case_dir/stderr")"
assert_contains "$(cat "$case_dir/stdout")" 'ran:'
printf 'ok: manifest new location only\n'

fixture manifest_legacy_only
mv "$case_dir/repo/.config/develop-tools.json" "$case_dir/repo/.develop-tools.json"
run_resolver ci
[ "$result" -ne 0 ] || fail_test 'legacy-only manifest unexpectedly passed'
assert_contains "$(cat "$case_dir/stderr")" '旧い置き場です'
assert_contains "$(cat "$case_dir/stderr")" '.config/develop-tools.json へ移す'
printf 'ok: manifest legacy location only fails\n'

fixture manifest_both
cp "$case_dir/repo/.config/develop-tools.json" "$case_dir/repo/.develop-tools.json"
run_resolver ci
[ "$result" -ne 0 ] || fail_test 'both manifests unexpectedly passed'
assert_contains "$(cat "$case_dir/stderr")" '.config/develop-tools.json と .develop-tools.json の両方があります'
printf 'ok: both manifests fail naming both paths\n'

fixture local_binary
mkdir "$case_dir/local"
printf '#!/bin/sh\nprintf "local:%%s\\n" "$*"\n' > "$case_dir/local/$binary"
chmod +x "$case_dir/local/$binary"
LOCAL_BIN=$case_dir/local
run_resolver ci 'arg with space'
[ "$result" -eq 0 ] || fail_test 'local binary failed'
assert_contains "$(cat "$case_dir/stdout")" 'local:arg with space'
[ ! -e "$case_dir/curl.log" ] || fail_test 'local binary fetched asset'
LOCAL_BIN=$case_dir/missing
run_resolver pre-commit
[ "$result" -ne 0 ] || fail_test 'missing local binary passed'
unset LOCAL_BIN
printf 'ok: explicit local binary\n'

fixture unsupported_target
FAKE_OS=Windows_NT
run_resolver pre-commit
[ "$result" -eq 0 ] || fail_test 'unsupported target stopped pre-commit'
run_resolver ci
[ "$result" -ne 0 ] || fail_test 'unsupported target passed ci'
unset FAKE_OS
[ ! -e "$case_dir/curl.log" ] || fail_test 'unsupported target fetched asset'
printf 'ok: unsupported target modes\n'

# The pinned release has no Windows binaries yet, so MSYS2 and Git for Windows bash use
# the tools on PATH (<name>.exe or <name>). The PATH here leaves out the caller's tools.
windows_bin() {
  path_tools=$case_dir/local
  mkdir -p "$path_tools"
  printf '#!/bin/sh\nprintf "path:%%s\\n" "$*"\n' > "$path_tools/$1"
  chmod +x "$path_tools/$1"
}
fixture windows_msys_exe
windows_bin "$binary.exe"
windows_bin develop-tools.exe
FAKE_OS=MSYS_NT-10.0-26100
RUN_PATH=$case_dir/fakebin:$case_dir/local
run_resolver ci 'arg with space'
[ "$result" -eq 0 ] || fail_test "MSYS2 did not use the tool on PATH: $(cat "$case_dir/stderr")"
assert_contains "$(cat "$case_dir/stdout")" 'path:arg with space'
assert_contains "$(cat "$case_dir/stderr")" "$path_tools/$binary.exe"
run_bin_dir ci
[ "$result" -eq 0 ] || fail_test "MSYS2 bin-dir did not use the tools on PATH: $(cat "$case_dir/stderr")"
[ "$(cat "$case_dir/stdout")" = "$path_tools" ] || fail_test 'MSYS2 bin-dir returned an unexpected path'
unset FAKE_OS RUN_PATH
[ ! -e "$case_dir/curl.log" ] || fail_test 'MSYS2 fallback fetched asset'

fixture windows_mingw_plain
windows_bin "$binary"
FAKE_OS=MINGW64_NT-10.0-26100
RUN_PATH=$case_dir/fakebin:$case_dir/local
run_resolver ci
[ "$result" -eq 0 ] || fail_test "Git for Windows did not use the tool on PATH: $(cat "$case_dir/stderr")"
assert_contains "$(cat "$case_dir/stdout")" 'path:'
unset FAKE_OS RUN_PATH

fixture windows_without_tool
windows_bin other-tool
FAKE_OS=MSYS_NT-10.0-26100
RUN_PATH=$case_dir/fakebin:$case_dir/local
run_resolver pre-commit
[ "$result" -eq 0 ] || fail_test 'Windows without the tool stopped pre-commit'
run_resolver ci
[ "$result" -ne 0 ] || fail_test 'Windows without the tool passed ci'
assert_contains "$(cat "$case_dir/stderr")" '対象外の target'
run_bin_dir ci
[ "$result" -ne 0 ] || fail_test 'Windows bin-dir without develop-tools passed ci'
unset FAKE_OS RUN_PATH
[ ! -e "$case_dir/curl.log" ] || fail_test 'Windows without the tool fetched asset'

# mac and Linux keep the pinned release even when the tool is on PATH.
fixture linux_ignores_path_tool
windows_bin "$binary"
RUN_PATH=$case_dir/fakebin:$case_dir/local:$PATH
run_resolver ci
[ "$result" -eq 0 ] || fail_test "Linux failed with the tool on PATH: $(cat "$case_dir/stderr")"
assert_contains "$(cat "$case_dir/stdout")" 'ran:'
fixture darwin_ignores_path_tool
windows_bin "$binary"
FAKE_OS=Darwin FAKE_ARCH=arm64
RUN_PATH=$case_dir/fakebin:$case_dir/local:$PATH
run_resolver ci
unset FAKE_OS FAKE_ARCH RUN_PATH
[ "$result" -ne 0 ] || fail_test 'Darwin used the tool on PATH instead of the pinned release'
case "$(cat "$case_dir/stdout")" in *path:*) fail_test 'Darwin ran the tool on PATH' ;; esac
printf 'ok: only MSYS2 and Git for Windows fall back to the tools on PATH\n'

fixture parallel
# uutils 0.8.0 can return success after losing mkdir's creation race.
# Reproduce that result deterministically; only an actual creation emits -v output.
# shellcheck disable=SC2016
printf '#!/bin/sh\n"%s" "$@" && exit 0\nfor directory do :; done\n[ -d "$directory" ]\n' "$(real_command mkdir)" > "$case_dir/fakebin/mkdir"
chmod +x "$case_dir/fakebin/mkdir"
CURL_DELAY=0.2
run_resolver ci parallel &
first=$!
run_resolver ci parallel &
second=$!
wait "$first" || fail_test 'first parallel invocation failed'
wait "$second" || fail_test 'second parallel invocation failed'
unset CURL_DELAY
[ "$(wc -l < "$case_dir/curl.log")" -eq 2 ] || fail_test 'parallel calls fetched twice'
printf 'ok: parallel cache install\n'

fixture parallel_stale_lock
lock=$case_dir/cache/develop-tools/$version/$target.lock
mkdir -p "$lock"
printf '99999999\n' > "$lock/pid"
# Hold the waiter just after it sees the stale lock. Let the owner reclaim it
# and start fetching, then let the waiter recheck the new, live lock.
gate=$case_dir/fakebin
cat > "$gate/stale-gates.sh" <<'SH'
wait_for_gate() {
  deadline=$(( $(date +%s) + 30 ))
  until [ -f "$1" ]; do
    if [ "$(date +%s)" -ge "$deadline" ]; then
      printf 'stale-lock fixture did not reach %s\n' "${1##*/}" >&2
      return 1
    fi
    /bin/sleep 0.05
  done
}
SH
STALE_MKDIR=$(real_command mkdir) || fail_test 'mkdir executable is required'
export STALE_MKDIR
cat > "$gate/mkdir" <<'SH'
#!/bin/sh
gate=${0%/*}
. "$gate/stale-gates.sh"
case "${STALE_CALLER:-}:${1:-}:${2:-}" in
  waiter:-v:*.lock.reap)
    : > "$gate/stale-seen"
    wait_for_gate "$gate/owner-fetching" || exit 1
    ;;
esac
exec "$STALE_MKDIR" "$@"
SH
mv "$gate/curl" "$gate/curl-original"
cat > "$gate/curl" <<'SH'
#!/bin/sh
gate=${0%/*}
. "$gate/stale-gates.sh"
if [ "${STALE_CALLER:-}" = owner ] && [ "$1" != --help ] && [ ! -f "$gate/owner-fetching" ]; then
  : > "$gate/owner-fetching"
  wait_for_gate "$gate/waiter-blocked" || exit 1
fi
exec "$gate/curl-original" "$@"
SH
cat > "$gate/sleep" <<'SH'
#!/bin/sh
gate=${0%/*}
. "$gate/stale-gates.sh"
[ "${STALE_CALLER:-}" = waiter ] || exit 1
: > "$gate/waiter-blocked"
wait_for_gate "$gate/owner-finished"
SH
chmod +x "$gate/mkdir" "$gate/curl" "$gate/sleep"
# shellcheck disable=SC1091
. "$gate/stale-gates.sh"
STALE_CALLER=waiter RESOLVER_OUTPUT_SUFFIX=.waiter run_resolver ci waiter &
waiter=$!
if ! wait_for_gate "$gate/stale-seen"; then
  : > "$gate/owner-finished"
  wait "$waiter" || :
  fail_test "waiter did not observe the stale lock: $(cat "$case_dir/stderr.waiter")"
fi
(STALE_CALLER=owner RESOLVER_OUTPUT_SUFFIX=.owner run_resolver ci owner)
owner_result=$?
: > "$gate/owner-finished"
wait "$waiter"
waiter_result=$?
unset STALE_MKDIR
[ "$owner_result" -eq 0 ] || fail_test "stale-lock owner failed ($owner_result): $(cat "$case_dir/stderr.owner")"
[ "$waiter_result" -eq 0 ] || fail_test "stale-lock waiter failed ($waiter_result): $(cat "$case_dir/stderr.waiter")"
assert_contains "$(cat "$case_dir/stdout.owner")" 'ran:owner'
assert_contains "$(cat "$case_dir/stdout.waiter")" 'ran:waiter'
[ "$(wc -l < "$case_dir/curl.log")" -eq 2 ] || fail_test 'stale-lock callers fetched twice'
printf 'ok: parallel stale lock recovery\n'

for source in github gh anonymous; do
  fixture "auth_$source"
  case "$source" in
    github) TEST_GITHUB_TOKEN=fake-github-token TEST_GH_TOKEN=fake-gh-token EXPECT_TOKEN=$TEST_GITHUB_TOKEN ;;
    gh) TEST_GITHUB_TOKEN='' TEST_GH_TOKEN=fake-gh-token EXPECT_TOKEN=$TEST_GH_TOKEN ;;
    anonymous) TEST_GITHUB_TOKEN='' TEST_GH_TOKEN='' EXPECT_TOKEN='' ;;
  esac
  run_resolver ci
  [ "$result" -eq 0 ] || fail_test "$source download failed: $(cat "$case_dir/stderr")"
  if [ "$source" = anonymous ]; then
    [ "$(wc -l < "$case_dir/curl.log")" -eq 2 ] || fail_test 'anonymous did not use two public URLs'
    ! grep -Fq '/releases/tags/' "$case_dir/curl.log" || fail_test 'anonymous used API'
  else
    [ "$(wc -l < "$case_dir/curl.log")" -eq 3 ] || fail_test "$source did not fetch metadata and both assets"
    grep -Fq '/releases/tags/' "$case_dir/curl.log" || fail_test "$source did not use API"
  fi
done
unset TEST_GITHUB_TOKEN TEST_GH_TOKEN EXPECT_TOKEN
printf 'ok: token selection and anonymous fallback\n'

for style in cr lf; do
  fixture "malformed_token_$style"
  case "$style" in
    cr) line_break=$(printf '\r') ;;
    lf) line_break='
' ;;
  esac
  TEST_GITHUB_TOKEN="invalid-fake${line_break}token" TEST_GH_TOKEN=unused-fake-token
  run_resolver ci
  [ "$result" -ne 0 ] || fail_test 'token with a line break was accepted'
  assert_contains "$(cat "$case_dir/stderr")" '認証 token に改行'
  [ ! -e "$case_dir/curl.log" ] || fail_test 'token with a line break reached a request'
done
unset TEST_GITHUB_TOKEN TEST_GH_TOKEN
printf 'ok: invalid Authorization header values fail before a request\n'

fixture auth_rejected
TEST_GITHUB_TOKEN=fake-token EXPECT_TOKEN=fake-token FAKE_HTTP_STATUS=401
run_resolver pre-commit
[ "$result" -ne 0 ] || fail_test 'authenticated 401 skipped pre-commit'
assert_contains "$(cat "$case_dir/stderr")" '認証が拒否されました'
! grep -Fq 'https://github.com/' "$case_dir/curl.log" || fail_test '401 downgraded to public URL'
unset TEST_GITHUB_TOKEN EXPECT_TOKEN FAKE_HTTP_STATUS
printf 'ok: authenticated rejection fails closed in pre-commit\n'

for condition in duplicate missing; do
  fixture "auth_$condition"
  TEST_GITHUB_TOKEN=fake-token EXPECT_TOKEN=fake-token FAKE_ASSETS=$condition
  run_resolver ci
  [ "$result" -ne 0 ] || fail_test "$condition metadata was accepted"
  [ ! -e "$case_dir/cache/develop-tools/$version/$target/.sha256" ] || fail_test "$condition was cached"
  ! grep -Fq 'https://github.com/' "$case_dir/curl.log" || fail_test "$condition downgraded to public URL"
done
unset TEST_GITHUB_TOKEN EXPECT_TOKEN FAKE_ASSETS
printf 'ok: metadata asset uniqueness and no downgrade\n'

fixture auth_checksum
TEST_GITHUB_TOKEN=fake-token EXPECT_TOKEN=fake-token
printf '%064d  %s\n' 0 "$asset" > "$case_dir/releases/SHA256SUMS"
run_resolver ci
[ "$result" -ne 0 ] || fail_test 'authenticated checksum mismatch passed'
pack_payload
printf '{"version":"%s","sha256":{"%s":"%064d"}}\n' "$version" "$target" 0 > "$case_dir/repo/.config/develop-tools.json"
run_resolver ci
[ "$result" -ne 0 ] || fail_test 'authenticated manifest mismatch passed'
unset TEST_GITHUB_TOKEN EXPECT_TOKEN
printf 'ok: authenticated SHA256SUMS and manifest verification\n'
fi

fixture auth_http
cat > "$case_dir/auth-http.server.ts" <<'TS'
import { writeFileSync } from "node:fs";
import { join } from "node:path";

const [root, asset, version] = Bun.argv.slice(2);
if (!root || !asset || !version) throw new Error("expected fixture root, asset and version");

let attempts = 0;
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  fetch(request, server) {
    const pathname = new URL(request.url).pathname;
    if (pathname.endsWith("/releases/tags/v" + version)) {
      return Response.json({ assets: [{ name: asset, id: 11 }, { name: "SHA256SUMS", id: 12 }] });
    }
    if (pathname.endsWith("/releases/assets/11")) {
      attempts += 1;
      writeFileSync(join(root, "attempts"), String(attempts));
      if (attempts === 1) return new Response(null, { status: 503 });
      return Response.redirect("http://localhost:" + server.port + "/blob", 302);
    }
    if (pathname.endsWith("/releases/assets/12")) {
      return new Response(Bun.file(join(root, "releases", "SHA256SUMS")));
    }
    if (pathname === "/blob") {
      if (request.headers.has("Authorization")) {
        writeFileSync(join(root, "leak"), "authorization forwarded");
        return new Response(null, { status: 400 });
      }
      return new Response(Bun.file(join(root, "releases", asset)));
    }
    return new Response(null, { status: 404 });
  },
});
console.error("readiness: bound to loopback");
console.log(server.port);
TS
cat > "$case_dir/fakebin/curl" <<'BASH'
#!/usr/bin/env bash
if [[ $1 == --help ]]; then printf '%s\n' '--retry-all-errors'; exit 0; fi
args=()
while (($#)); do
  case "$1" in
    --proto|--proto-redir) shift 2 ;;
    https://api.github.com/*) args+=("http://127.0.0.1:${TEST_SERVER_PORT}/${1#https://api.github.com/}"); shift ;;
    *) args+=("$1"); shift ;;
  esac
done
exec "$REAL_CURL" "${args[@]}"
BASH
chmod +x "$case_dir/fakebin/curl"
# Publish a complete port line only after bind. Reading a regular file cannot
# block while the server starts, so the shell can check both exit and the deadline.
: > "$case_dir/port" || fail_test 'could not create fake server readiness file'
bun "$case_dir/auth-http.server.ts" "$case_dir" "$asset" "$version" \
  > "$case_dir/port" 2> "$case_dir/server.log" &
server_pid=$!
deadline=$(( $(date +%s) + 30 ))
while ! IFS= read -r TEST_SERVER_PORT < "$case_dir/port"; do
  if ! kill -0 "$server_pid" 2>/dev/null; then
    server_exit=0
    wait "$server_pid" || server_exit=$?
    server_pid=
    fail_test "fake server exited before readiness (exit $server_exit): $(cat "$case_dir/server.log")"
  fi
  if [ "$(date +%s)" -ge "$deadline" ]; then
    printf 'readiness timeout: server process (PID, state, command)\n' >&2
    ps -o pid= -o stat= -o comm= -p "$server_pid" >&2 || :
    fail_test "fake server readiness timed out: $(cat "$case_dir/server.log")"
  fi
  sleep 0.05
done
case "$TEST_SERVER_PORT" in
  ''|*[!0-9]*) fail_test "fake server sent an invalid readiness port: $(cat "$case_dir/server.log")" ;;
esac
REAL_CURL=$(real_command curl)
TEST_GITHUB_TOKEN=fake-token
run_resolver ci
[ "$result" -eq 0 ] || fail_test "redirect or retry failed: $(cat "$case_dir/stderr")"
[ "$(cat "$case_dir/attempts")" -eq 2 ] || fail_test 'HTTP 503 was not retried once'
[ ! -e "$case_dir/leak" ] || fail_test 'Authorization crossed redirect hosts'
kill "$server_pid"
wait "$server_pid" 2>/dev/null || :
server_pid=
unset TEST_SERVER_PORT REAL_CURL TEST_GITHUB_TOKEN
printf 'ok: real curl retry and cross-host Authorization stripping\n'

cleanup
trap - 0
[ ! -e "$root" ] || fail_test 'test temporary directory was not removed'
printf 'ok: test temporary directory cleanup\n'
