#!/usr/bin/env bash
# Run the Pathland load test against a server-side rendered + WebSocket demo.
#
#   PROFILE=smoke  ./scripts/loadtest.sh
#   PROFILE=stress CONFIRM=yes ./scripts/loadtest.sh
#   TARGET=http://localhost:8080 PROFILE=smoke ./scripts/loadtest.sh
#
# Uses `k6` when installed; otherwise falls back to the grafana/k6 Docker image.
# See loadtest/README.md for options and interpretation.
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/lib.sh"

PROFILE="${1:-${PROFILE:-stress}}"
TARGET="${TARGET:-https://demo.pathland.dev}"
CONFIRM="${CONFIRM:-no}"

case "$PROFILE" in
    smoke|stress|soak) ;;
    *)
        echo "Unknown profile '$PROFILE' (expected smoke|stress|soak)" >&2
        exit 1
        ;;
esac

case "$TARGET" in
    http://localhost*|http://127.0.0.1*|http://0.0.0.0*|http://\[::1\]*|http://host.docker.internal*|https://host.docker.internal*) ;;
    *)
        if [ "$PROFILE" != "smoke" ] && [ "$CONFIRM" != "yes" ]; then
            cat >&2 <<EOF
Refusing to run the '$PROFILE' profile against $TARGET without confirmation.

This is a shared, single-CPU public demo behind Cloudflare/Render. A stress run
can degrade it for other users and may trip edge rate limits.

  - Run a safe sanity check first:  PROFILE=smoke ./scripts/loadtest.sh
  - Then, if you intend to stress it: CONFIRM=yes ./scripts/loadtest.sh $PROFILE

For capacity numbers, prefer a controlled deployment instead.
EOF
            exit 1
        fi
        ;;
esac

echo "Pathland load test"
echo "  profile: $PROFILE"
echo "  target:  $TARGET"
if [ "$PROFILE" != "smoke" ]; then
    echo "  WARNING: a $PROFILE run sends real load to $TARGET."
fi

K6_ENV=(-e TARGET="$TARGET" -e PROFILE="$PROFILE")
for name in MAX_VUS CLICKS THINK_MS FIRST_CLICK_DELAY_MS \
    CLICK_TIMEOUT_MS SESSION_TIMEOUT_MS RESYNC RECONNECT_EVERY ROUTE_MIX \
    ORIGIN METRICS VIEWPORT_WIDTH VIEWPORT_HEIGHT; do
    value="${!name:-}"
    if [ -n "$value" ]; then
        K6_ENV+=(-e "$name=$value")
    fi
done

K6_IMAGE="${K6_IMAGE:-grafana/k6:latest}"

if [ "${DRY_RUN:-no}" = "yes" ]; then
    printf 'k6 run'
    printf ' %q' "${K6_ENV[@]}"
    printf ' pathland.js\n'
    exit 0
fi

if command -v k6 >/dev/null 2>&1; then
    # Run from the loadtest directory so handleSummary()'s relative report path
    # lands next to the test (matching the Docker container's workdir). This
    # must run in the main shell: an `exec` inside a subshell would let the
    # script fall through to the Docker fallback after a successful native run.
    cd "$ROOT/loadtest"
    exec k6 run "${K6_ENV[@]}" pathland.js
fi

if command -v docker >/dev/null 2>&1; then
    echo "  k6 not found; using $K6_IMAGE."
    case "$TARGET" in
        http://localhost*|http://127.0.0.1*)
            echo "  note: inside Docker, localhost is the container." >&2
            echo "        use TARGET=http://host.docker.internal:8080 on macOS." >&2
            ;;
    esac
    exec docker run --rm -i \
        -v "$ROOT/loadtest:/loadtest" \
        -w /loadtest \
        "$K6_IMAGE" run "${K6_ENV[@]}" pathland.js
fi

cat >&2 <<EOF
Neither k6 nor Docker is installed.

Install k6:
  brew install k6                 # macOS
  https://grafana.com/docs/k6/latest/set-up/install-k6/

Or install Docker and re-run (the script uses grafana/k6).
EOF
exit 1
