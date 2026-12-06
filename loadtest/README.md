# Pathland load test (k6)

A realistic load test for a Pathland server-side rendered app and its live
WebSocket delta transport. It targets the Quarkus demo by default:

- `https://demo.pathland.dev/` — music player, with the embedded `/ad` proxy
- `https://demo.pathland.dev/ad` — the mounted ad app
- `https://demo.pathland.dev/kotlin` — the mounted Kotlin app

Each session performs SSR, opens the app's `/_pathland/ws` connection, sends the
`META::ENVIRONMENT` first message, probes liveness with `META::PING`, clicks a
real button, measures the delta round-trip, and closes. A fraction of sessions
also reconnect with `META::RESYNC` to exercise snapshot delivery.

## Safety

`https://demo.pathland.dev` is a shared, single-CPU public demo behind
Cloudflare/Render. The `stress` profile (the default) ramps to 150 VUs. Results
from a shared public deployment reflect the edge and the demo's small container,
not Pathland capacity in general; use a controlled deployment for capacity
numbers.

The wrapper refuses a non-smoke profile against a non-local target unless you
pass `CONFIRM=yes`:

```bash
PROFILE=smoke ./scripts/loadtest.sh                 # safe
CONFIRM=yes ./scripts/loadtest.sh stress            # intentional stress run
```

Local targets (`localhost`, `127.0.0.1`, `host.docker.internal`) are exempt from
the confirmation guard.

## Prerequisites

Either install k6:

```bash
brew install k6          # macOS
# or follow https://grafana.com/docs/k6/latest/set-up/install-k6/
```

or use Docker; the wrapper falls back to `grafana/k6:latest` automatically
(override with `K6_IMAGE`):

```bash
docker run --rm -i -v "$PWD/loadtest:/loadtest" -w /loadtest \
  grafana/k6 run -e TARGET=https://demo.pathland.dev -e PROFILE=smoke pathland.js
```

No `npm install` is needed for the load test itself.

## Quick start

```bash
# 1. Validate the protocol encoders against spec/CONFORMANCE.md
cd loadtest && npm test && cd ..

# 2. Always start with a small local smoke run
./scripts/run-quarkus-demo.sh            # terminal 1
TARGET=http://localhost:8080 PROFILE=smoke ./scripts/loadtest.sh

# 3. Safe live sanity check
PROFILE=smoke ./scripts/loadtest.sh

# 4. Stress the public demo (long-running; confirm first)
CONFIRM=yes ./scripts/loadtest.sh stress
```

Useful overrides:

```bash
TARGET=http://localhost:8080 \
PROFILE=stress MAX_VUS=50 CLICKS=2 THINK_MS=250 \
CONFIRM=yes ./scripts/loadtest.sh
```

## Profiles

| Profile | Shape | Thresholds |
|---|---|---|
| `smoke` | ramp 2 → 5 VUs, ~40s total | strict; suitable for local/live sanity |
| `stress` (default) | ramp 20 → 50 → 100 → 150 VUs over ~9m, then drain | coarse guard only; finds the breaking point |
| `soak` | 10 VUs for ~30m | loose; backpressure/leak checks |

The `assets` scenario runs alongside at 1 VU and fetches the content-hashed
DOM bundle, base CSS, a cover image, and a byte-range audio request.

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `TARGET` | `https://demo.pathland.dev` | base URL (`http(s)://host[:port]`) |
| `PROFILE` | `stress` | `smoke`, `stress`, or `soak` |
| `MAX_VUS` | `150` | stress ramp ceiling |
| `CLICKS` | `3` | clicks per session |
| `THINK_MS` | `500` | think time before each click / between iterations |
| `FIRST_CLICK_DELAY_MS` | `300` | warm-up before the first click (lets the `/` proxy connect) |
| `CLICK_TIMEOUT_MS` | `4000` | max wait for a click's `SET_TEXT` delta |
| `SESSION_TIMEOUT_MS` | `20000` | force-close a stuck session |
| `RESYNC` | `false` | send `META::RESYNC` on every session |
| `RECONNECT_EVERY` | `10` | every Nth session reconnects with `RESYNC` (0 disables) |
| `ROUTE_MIX` | `/,/,/,/,/,/,/ad,/kotlin` | comma-separated route rotation |
| `ORIGIN` | `TARGET` | WebSocket `Origin` header (same-origin by default) |
| `VIEWPORT_WIDTH` / `VIEWPORT_HEIGHT` | `1280` / `800` | `META::ENVIRONMENT` viewport |
| `METRICS` | `true` | scrape `/q/metrics` before/after and print deltas |
| `K6_IMAGE` | `grafana/k6:latest` | Docker image used when `k6` is not installed |
| `DRY_RUN` | `no` | print the resolved `k6 run …` command and exit |

The wrapper forwards these variables to k6. The test uses a fresh `wid` per session, so persisted state starts at its
defaults (`Count: 0`, `Clicked 0 times`) and click assertions are deterministic.

## What is measured

Client-side k6 metrics:

- `http_req_duration{op:ssr}`, `http_req_failed`, `checks`
- `ws_connect_ms` — WS handshake
- `ws_ready_ms` — environment sent → `META::PONG`
- `ws_snapshot_ms` — `RESYNC` → first structural batch (when enabled)
- `ws_click_rtt_ms` — `EVENT:POINTER_UP` → matching `PARAMETER:SET_TEXT`
- `ws_session_ms`, `ws_sessions_total`
- `ws_session_errors`, `ws_click_failures` (rates)

`setup()`/`teardown()` optionally read `/q/metrics` and print a delta for
`pathland_sessions_opened_total`, `sessions_closed_total`, `events_received_total`,
`resync_requested_total`, `batches_sent_total`, `bytes_sent_total`,
`inbound_dropped_total`, and `ws_failures_total`. These are context only; the
public demo's metrics may be noisy or absent.

The journey also re-reports each `VIEW_THAT_FITS` slot's selected index as
`EVENT:FIT_CHANGED` on open, matching the DOM client. Without that report the
server keeps every fit candidate alive and emits each candidate's lazy list;
`bytes_sent_total` then looks roughly 3× higher per session. If you compare byte
metrics across tools, make sure they send the fit selection.

A `loadtest-summary.json` (full k6 summary) is written to `loadtest/` by the
wrapper (or to the current directory for a direct `k6 run`); both locations are
git-ignored.

## Protocol correctness

`lib/plpl.js` is a small, dependency-free PLPL codec: batch header, 16-byte
opcodes, a string section, `META:ENVIRONMENT`, `META:PING`, `META:RESYNC`, and
`EVENT:POINTER_UP`. `test/plpl.test.js` pins its output byte-for-byte to the
golden vectors in [`spec/CONFORMANCE.md`](../spec/CONFORMANCE.md) (vectors 10,
16, 16a, 30, 31), so the load test cannot drift from the wire format.

If the demo's markup changes (for example, a button label), `setup()` logs a
warning and falls back to the known node id. Click failures then show up in
`ws_click_failures`, rather than the test silently clicking the wrong node.

`test/runner.test.js` also pins the wrapper's runner selection: a native k6 run
must exit the wrapper (never fall through to the Docker fallback), and Docker
must only run when k6 is absent.

## Troubleshooting

- `Pathland target ... is not reachable at /`: `setup()` aborted because the app
  was not up yet. Wait for the SSR route (Quarkus: `/q/health` → `200`) and
  re-run. The run exits instead of spinning failed iterations.
- Running the Docker fallback on macOS: `localhost` inside the container is the
  container, not the host. Use `TARGET=http://host.docker.internal:8080`.
- `k6 not found; using grafana/k6` when k6 is installed: that shell's `PATH`
  does not include Homebrew's bin; run `export PATH="/opt/homebrew/bin:$PATH"`
  or invoke the script from a login shell.

## Interpreting results

- Run `smoke` first; it proves the protocol path and gives a latency baseline.
- In `stress`, watch for the VU stage where `ws_connect_ms`/`ws_click_rtt_ms`
  turn upward, `ws_session_errors` rises, or connections drop. That is the
  interesting breaking point for this deployment.
- Compare client metrics with the `/q/metrics` delta: `sessions_opened` is at
  least `ws_sessions_total` (each `/` session also opens a server-side `/ad`
  proxy session, and the mix hits `/ad` and `/kotlin` directly), while
  `inbound_dropped_total` should not grow.
- Latency includes your network path to Cloudflare/Render. Run from a stable
  region/VM for comparable runs.
