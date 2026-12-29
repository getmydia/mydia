#!/bin/bash
# Runs the player integration tests against an already-running E2E stack, on
# the client VM of the player-e2e NixOS test (nix/tests/player-e2e.nix). The
# working directory is a copy of player-codegen, so dependencies are resolved
# and code is generated already; the VM has no network for `pub get`.
set -euo pipefail

TEST_TARGET="${E2E_TEST_TARGET:-integration_test/all_tests.dart}"

# The fewest tests of the `playback` group (integration_test/playback_test.dart)
# that must pass. A skipped test, or one that returns before asserting, still
# leaves `flutter test` at exit 0, so this count is what notices the group
# quietly testing less. Adding a playback test means raising it; removing one
# means lowering it in the same change.
PLAYBACK_MIN_PASSED=7

# The same for the `jellyfin` group (integration_test/jellyfin_playback_test.dart),
# which skips itself when JELLYFIN_URL is unset: a run that lost its Jellyfin
# node would otherwise pass without playing anything from it.
JELLYFIN_MIN_PASSED=1

# Counts the passed tests in the run's JSON report. nix/tests/player-e2e.nix
# passes its store path; from a checkout it sits in scripts/ci.
ASSERT_TEST_COUNT="${ASSERT_TEST_COUNT:-$(dirname "${BASH_SOURCE[0]}")/../ci/assert-test-count.sh}"

echo "============================================"
echo "Flutter E2E Integration Test Runner"
echo "============================================"
echo "  MYDIA_URL:       ${MYDIA_URL:-not set}"
echo "  RELAY_URL:       ${RELAY_URL:-not set}"
echo "  E2E_TEST_TARGET: ${TEST_TARGET}"
echo ""

wait_for() {
    name="$1"
    url="$2"
    attempt=0
    while [ "$attempt" -lt 30 ]; do
        if curl -sf "${url}/health" >/dev/null 2>&1; then
            echo "  ${name} is ready"
            return 0
        fi
        attempt=$((attempt + 1))
        sleep 2
    done
    echo "ERROR: ${name} not available at ${url}" >&2
    return 1
}

wait_for "Mydia" "${MYDIA_URL}"
wait_for "Relay" "${RELAY_URL}"

if [ ! -f "$TEST_TARGET" ]; then
    echo "ERROR: test target not found: $TEST_TARGET" >&2
    exit 1
fi

# Started in the background below, where a missing binary would only show as
# a fullscreen test that times out, so check for it up front.
if ! command -v openbox >/dev/null 2>&1; then
    echo "ERROR: openbox is not on PATH; the playback tests need it as the Xvfb window manager" >&2
    exit 1
fi

# Checked up front for the same reason: it runs only after the whole suite.
if [ ! -f "$ASSERT_TEST_COUNT" ]; then
    echo "ERROR: test count guard not found at $ASSERT_TEST_COUNT" >&2
    exit 1
fi

# The clips integration_test/playback_test.dart plays, written fresh each run:
# the VM has no network to fetch fixtures from. The subtitle clip is the same
# video with one English SRT cue over its whole length.
CLIPS_DIR=$(mktemp -d)
echo "Generating playback clips in ${CLIPS_DIR}..."
ffmpeg -hide_banner -loglevel error -y \
    -f lavfi -i testsrc2=duration=10:size=1280x720:rate=24 \
    -f lavfi -i sine=frequency=440:duration=10 \
    -c:v libx264 -preset ultrafast -pix_fmt yuv420p \
    -c:a aac -b:a 128k \
    -shortest \
    "${CLIPS_DIR}/e2e_sdr.mp4"
printf '1\n00:00:00,000 --> 00:00:10,000\nMydia playback subtitle check\n' \
    > "${CLIPS_DIR}/e2e_subs.srt"
ffmpeg -hide_banner -loglevel error -y \
    -i "${CLIPS_DIR}/e2e_sdr.mp4" -i "${CLIPS_DIR}/e2e_subs.srt" \
    -map 0:v -map 0:a -map 1:s -c:v copy -c:a copy -c:s srt \
    -metadata:s:s:0 language=eng \
    "${CLIPS_DIR}/e2e_subs.mkv"

# The tests read the clips directory and the claim code from the environment
# (integration_test/helpers/e2e_env.dart), not from dart-defines, so every
# build below has the same defines as the prebuilt bundle CI starts from
# (ciInternal.player-e2e-bundle) and the claim code, minted after the build,
# never forces a recompile.
export MYDIA_E2E_CLIPS="$CLIPS_DIR"

# The one define the app reads at compile time (metadataRelayBaseUrl).
dart_defines=(
    "--dart-define=RELAY_URL=${RELAY_URL}"
)

# Build the Linux debug app for the test target before minting the claim
# code. The code is single-use and expires 300 s after it is minted, and a
# cold build (CMake, the native plugins, the Dart kernel) is most of that on
# a slow runner. `flutter test -d linux` runs with the same defines, so it
# reuses this build.
#
# E2E_PREBUILT names a store copy of player/build and player/.dart_tool from
# the same build made outside the VM (ciInternal.player-e2e-bundle, in
# nix/ci/player.nix), at this same absolute path. Laid over the tree, it
# leaves this build with nothing or next to nothing to do, instead of the
# whole CMake, native plugin and kernel build inside nested QEMU.
if [ -n "${E2E_PREBUILT:-}" ]; then
    echo "Restoring the prebuilt build from ${E2E_PREBUILT}..."
    mkdir -p build .dart_tool
    cp -a "${E2E_PREBUILT}/build/." build/
    cp -a "${E2E_PREBUILT}/dart_tool/." .dart_tool/
    chmod -R u+w build .dart_tool
fi
echo "Pre-building the Linux debug app..."
build_started=$SECONDS
flutter build linux --debug --target "$TEST_TARGET" "${dart_defines[@]}"
build_seconds=$((SECONDS - build_started))

# A prebuilt tree that this build did not reuse (the VM's environment or the
# defines drifted from the bundle's) costs minutes of native build here and a
# recompile in `flutter test`, which can outlast the VM test's limit. Say so
# up front, so a slow or timed-out run points at the cache miss. Reused, the
# build takes about 10 s (it still relinks, so the binary itself is no
# signal); a cold one takes minutes.
if [ -n "${E2E_PREBUILT:-}" ]; then
    if [ "$build_seconds" -gt 60 ]; then
        echo "WARNING: the build took ${build_seconds}s, so it did not reuse ${E2E_PREBUILT};" \
            "this run compiles in the VM (see nix/ci/player.nix, player-e2e-bundle)" >&2
    else
        echo "  Reused the prebuilt build (${build_seconds}s)"
    fi
fi

echo "Logging in as test admin..."
LOGIN_RESPONSE=$(curl -sf "${MYDIA_URL}/api/graphql" \
    -H "Content-Type: application/json" \
    -d '{
        "query": "mutation Login($input: LoginInput!) { login(input: $input) { token } }",
        "variables": {
            "input": {
                "username": "'"${E2E_ADMIN_EMAIL:-admin@test.local}"'",
                "password": "'"${E2E_ADMIN_PASSWORD:-testpassword123}"'",
                "deviceId": "e2e-test-runner",
                "deviceName": "E2E Test Runner",
                "platform": "linux"
            }
        }
    }' 2>&1) || true

AUTH_TOKEN=$(echo "$LOGIN_RESPONSE" | jq -r '.data.login.token // empty' 2>/dev/null || true)
if [ -z "$AUTH_TOKEN" ]; then
    echo "ERROR: failed to login to Mydia" >&2
    echo "Response: $LOGIN_RESPONSE" >&2
    exit 1
fi
echo "  Login successful"

echo "Generating claim code..."
CLAIM_CODE=""
claim_attempt=0
while [ "$claim_attempt" -lt 30 ]; do
    CLAIM_RESPONSE=$(curl -sf "${MYDIA_URL}/api/graphql" \
        -H "Content-Type: application/json" \
        -H "Authorization: Bearer $AUTH_TOKEN" \
        -d '{"query": "mutation { generateClaimCode { code expiresAt relayRegistered } }"}' 2>&1) || true

    # A code the relay never received is still returned, with
    # relayRegistered false (remote_access.ex logs the registration error),
    # and pairing with it fails as "invalid or expired". With the app
    # prebuilt, the code is minted seconds after the server comes up, while
    # iroh is still giving up on its relays, so a failed registration is
    # retried here like a failed mint.
    CLAIM_CODE=$(echo "$CLAIM_RESPONSE" \
        | jq -r '.data.generateClaimCode | select(.relayRegistered == true) | .code // empty' 2>/dev/null || true)
    [ -n "$CLAIM_CODE" ] && break

    claim_attempt=$((claim_attempt + 1))
    claim_error=$(echo "$CLAIM_RESPONSE" | jq -r '
        if .data.generateClaimCode.relayRegistered == false then "not registered with the relay"
        else .errors[0].message // "unknown error" end' 2>/dev/null || true)
    echo "  Claim code attempt ${claim_attempt}/30 failed: ${claim_error:-empty or unparseable response}"
    sleep 2
done

if [ -z "$CLAIM_CODE" ]; then
    echo "ERROR: failed to generate claim code" >&2
    exit 1
fi
echo "  Claim code generated: $CLAIM_CODE"
export E2E_CLAIM_CODE="$CLAIM_CODE"

REPORT_DIR=$(mktemp -d)
REPORT_FILE="${REPORT_DIR}/e2e-report.json"

flutter_cmd=(
    flutter test "$TEST_TARGET"
    -d linux
    --concurrency=1
    --reporter expanded
    --file-reporter "json:${REPORT_FILE}"
    "${dart_defines[@]}"
)

test_exit=0
# openbox gives the bare Xvfb display a window manager: without one GTK's
# fullscreen request goes unanswered and the window never reports it, which
# playback_test.dart's fullscreen test needs. A window manager also keeps
# the window inside the screen, and xvfb-run's default screen is 640x480,
# which would push the login screen's Connect button out of the window: the
# screen is sized for a desktop instead.
#
# Every wait inside the suite has a deadline, but those are Dart timers, and a
# frozen GTK thread stops them along with the rest of the app (the media_kit
# software redraw that once locked a freed mutex did exactly that). So a
# watchdog follows the report the tests write: once it has not grown for
# stall_limit seconds, the app's native stacks are printed and the app is
# killed, which fails the run with something to read instead of a silent
# timeout of the whole VM test. It watches for progress, not the clock, because
# the suite takes 90 seconds on a good hosted runner and over ten minutes on a
# bad one; the slowest single test took two minutes there. suite_limit only ends
# a run that keeps reporting without finishing.
#
# `flutter test` exits once its app dies. If it does not (it hung before
# launching the app, or after losing it), the watchdog ends the whole run:
# setsid puts xvfb-run, Xvfb, openbox, the flutter tool and the app in one
# process group whose id is the background job's pid, since a background job
# of a script is never a group leader and setsid then runs it in place.
stall_limit=300
suite_limit=1500
setsid xvfb-run -a -s "-screen 0 1920x1080x24" \
    sh -c 'openbox & exec "$@"' sh "${flutter_cmd[@]}" &
test_pid=$!
(
    waited=0
    quiet=0
    reported=0
    while [ "$waited" -lt "$suite_limit" ] && [ "$quiet" -lt "$stall_limit" ]; do
        sleep 5 </dev/null >/dev/null 2>&1
        waited=$((waited + 5))
        quiet=$((quiet + 5))
        size=$(stat -c %s "$REPORT_FILE" 2>/dev/null || echo 0)
        if [ "$size" != "$reported" ]; then
            reported=$size
            quiet=0
        fi
    done
    echo "ERROR: flutter test still running after ${waited}s, ${quiet}s after its last report; native stacks of the app:" >&2
    for pid in $(pgrep -f 'bundle/mydia-player' || true); do
        timeout 90 gdb -p "$pid" -batch -ex "thread apply all bt 40" 2>&1 \
            | grep -v '^\[New LWP' >&2 || true
    done
    pkill -KILL -f 'bundle/mydia-player' || true
    waited=0
    while [ "$waited" -lt 30 ] && kill -0 "$test_pid" 2>/dev/null; do
        sleep 1 </dev/null >/dev/null 2>&1
        waited=$((waited + 1))
    done
    if kill -0 "$test_pid" 2>/dev/null; then
        echo "ERROR: flutter test did not exit without its app; killing the run" >&2
        kill -KILL -- "-$test_pid" 2>/dev/null || true
    fi
) &
watchdog=$!
wait "$test_pid" || test_exit=$?
kill "$watchdog" 2>/dev/null || true

echo ""
echo "Skipped tests across all of integration_test/ (static grep, not scoped to E2E_TEST_TARGET; see each skip reason):"
grep -rn "skip:" integration_test/ || echo "  none"

echo ""
# Only all_tests.dart puts the `playback` group in front of the names, and
# only the full suite should hold the pinned count. nix/tests/player-e2e.nix
# pins that target, so CI always runs the guard.
count_exit=0
if [ "$TEST_TARGET" = "integration_test/all_tests.dart" ]; then
    echo "Passed playback tests (minimum ${PLAYBACK_MIN_PASSED}):"
    bash "$ASSERT_TEST_COUNT" "$REPORT_FILE" "$PLAYBACK_MIN_PASSED" "playback " || count_exit=$?
    echo "Passed jellyfin tests (minimum ${JELLYFIN_MIN_PASSED}):"
    bash "$ASSERT_TEST_COUNT" "$REPORT_FILE" "$JELLYFIN_MIN_PASSED" "jellyfin " || count_exit=$?
else
    echo "Playback test count guard skipped: it runs only for integration_test/all_tests.dart, not ${TEST_TARGET}"
fi

if [ "$test_exit" -ne 0 ]; then
    exit "$test_exit"
fi
exit "$count_exit"
