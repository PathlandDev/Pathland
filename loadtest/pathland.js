// Pathland load test (k6).
//
// Full realistic journey: SSR page load -> binary PLPL WebSocket -> environment
// seeding -> heartbeat -> click round-trips (including the `/` player's embedded
// `/ad` proxy) -> close, with optional reconnect + META::RESYNC iterations.
//
// Usage:
//   PROFILE=smoke ./scripts/loadtest.sh
//   PROFILE=stress CONFIRM=yes ./scripts/loadtest.sh
//   TARGET=http://localhost:8080 PROFILE=smoke ./scripts/loadtest.sh
//
// All protocol bytes are encoded by lib/plpl.js and pinned to the golden vectors
// in spec/CONFORMANCE.md by `node --test loadtest/test`.

import http from 'k6/http';
import ws from 'k6/ws';
import { check, sleep } from 'k6';
import { Counter, Rate, Trend } from 'k6/metrics';

import {
  absoluteUrl,
  buildOptions,
  loadConfig,
  routeFor,
  wsUrl,
} from './lib/config.js';
import {
  encodeEnvironment,
  encodeFittedChanged,
  encodePing,
  encodePointerUp,
  encodeResync,
  hasPong,
  hasSetText,
  parseBatch,
  setTextValues,
  toBytes,
} from './lib/plpl.js';
import { findAssets, findButtonId, findFit, fitIndex } from './lib/ssr.js';
import { diffMetrics, parsePrometheus } from './lib/metrics.js';

const cfg = loadConfig();

export const options = buildOptions(cfg);

const wsConnectMs = new Trend('ws_connect_ms', true);
const wsReadyMs = new Trend('ws_ready_ms', true);
const wsSnapshotMs = new Trend('ws_snapshot_ms', true);
const wsClickRttMs = new Trend('ws_click_rtt_ms', true);
const wsSessionMs = new Trend('ws_session_ms', true);
const wsSessions = new Counter('ws_sessions_total');
const wsSessionErrors = new Rate('ws_session_errors');
const wsClickFailures = new Rate('ws_click_failures');

const LABELS = {
  '/': 'Click me',
  '/ad': 'Click me',
  '/kotlin': 'Increment',
};

// Fallbacks for a markup change; a parse failure is logged, and click failures
// surface the problem in the summary rather than silently hitting a wrong node.
const FALLBACK_IDS = {
  '/': 1073741828, // /ad proxy base 0x40000000 + the ad button id
  '/ad': 4,
  '/kotlin': 6,
};

function header(response, name) {
  if (!response || !response.headers) {
    return null;
  }
  const wanted = name.toLowerCase();
  const keys = Object.keys(response.headers);
  for (const key of keys) {
    if (key.toLowerCase() === wanted) {
      return response.headers[key];
    }
  }
  return null;
}

function scrape(cfg) {
  if (!cfg.metrics) {
    return null;
  }
  const res = http.get(absoluteUrl(cfg.target, '/q/metrics'), {
    tags: { op: 'metrics' },
    timeout: '5s',
  });
  if (res.status !== 200 || typeof res.body !== 'string') {
    return null;
  }
  return parsePrometheus(res.body);
}

export function setup() {
  const cfg = loadConfig();
  const routes = ['/', '/ad', '/kotlin'];
  const buttonIds = {};
  const fits = {};
  const setupFailures = [];
  let rootHtml = '';
  let rootOk = false;

  for (const route of routes) {
    const res = http.get(absoluteUrl(cfg.target, route), {
      tags: { op: 'setup', route },
      timeout: '15s',
    });
    if (res.status !== 200) {
      setupFailures.push(route + ' -> HTTP ' + res.status);
      continue;
    }
    if (route === '/') {
      rootHtml = res.body;
      rootOk = true;
    }
    fits[route] = findFit(res.body);
    const id = findButtonId(res.body, LABELS[route]);
    if (id === null) {
      setupFailures.push(route + ' -> button "' + LABELS[route] + '" not found');
    } else {
      buttonIds[route] = id;
    }
  }

  if (!rootOk) {
    throw new Error(
      'Pathland target ' + cfg.target + ' is not reachable at / (setup failures: ' +
      JSON.stringify(setupFailures) + '). Start the app and wait until the SSR route responds ' +
      '(Quarkus: /q/health) before running.',
    );
  }

  for (const route of routes) {
    if (!buttonIds[route]) {
      buttonIds[route] = FALLBACK_IDS[route];
      console.warn(
        'loadtest: falling back to node id ' + FALLBACK_IDS[route] +
        ' for ' + route + ' (check the SSR label/markup)',
      );
    }
  }

  const assets = findAssets(rootHtml);
  const metricsBefore = scrape(cfg);

  console.log(
    'loadtest: target=' + cfg.target +
    ' profile=' + cfg.profile +
    ' maxVus=' + cfg.maxVus +
    ' buttons=' + JSON.stringify(buttonIds) +
    ' fits=' + JSON.stringify(fits) +
    ' assets=' + JSON.stringify(Object.keys(assets)) +
    (setupFailures.length ? ' setupFailures=' + JSON.stringify(setupFailures) : ''),
  );

  return { cfg, buttonIds, fits, assets, metricsBefore };
}

export function teardown(data) {
  if (!data || !data.cfg || !data.metricsBefore) {
    return;
  }
  const after = scrape(data.cfg);
  const delta = diffMetrics(data.metricsBefore, after);
  console.log('loadtest: server /q/metrics delta ' + JSON.stringify(delta));
}

export function journey(data) {
  const cfg = data.cfg;
  const route = routeFor(cfg, __VU * 131 + __ITER);
  const res = http.get(absoluteUrl(cfg.target, route), {
    tags: { op: 'ssr', route },
    timeout: '20s',
  });

  const ok = check(res, {
    'SSR status is 200': (r) => r.status === 200,
    'SSR carries Pathland markup': (r) =>
      typeof r.body === 'string' && r.body.indexOf('data-pathland-id') >= 0,
    'SSR carries a CSP': (r) => header(r, 'content-security-policy') !== null,
  }, { route });

  if (!ok) {
    wsSessionErrors.add(true);
    // Back off: a dead/unready target must not make the VU spin as fast as it
    // can issue failed requests.
    sleep(1);
    return;
  }

  const targetId = data.buttonIds[route];
  if (!targetId) {
    wsSessionErrors.add(true);
    sleep(1);
    return;
  }

  const reconnect =
    cfg.reconnectEvery > 0 && ((__VU + __ITER) % cfg.reconnectEvery === 0);
  const fit = data.fits ? data.fits[route] : null;

  runSession(cfg, route, targetId, fit, false);
  if (reconnect) {
    runSession(cfg, route, targetId, fit, true);
  }

  sleep(cfg.thinkMs / 1000);
}

function makeWid(reconnect) {
  return (
    'lt-' + __VU + '-' + __ITER + '-' + (reconnect ? 'r' : 'c') + '-' +
    Date.now().toString(36) + '-' + Math.random().toString(36).slice(2, 8)
  );
}

function sendBatch(socket, bytes) {
  try {
    socket.sendBinary(
      bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
    );
  } catch (e) {
    // The close/error handler reports the failure.
  }
}

function clickMatches(route, values, expected) {
  const prefix = route === '/kotlin' ? 'Count: ' : 'Clicked ';
  for (const value of values) {
    if (value.indexOf(prefix) !== 0) {
      continue;
    }
    const parsed = Number.parseInt(value.slice(prefix.length), 10);
    if (Number.isFinite(parsed) && parsed >= expected) {
      return true;
    }
  }
  return false;
}

function runSession(cfg, route, targetId, fit, isReconnect) {
  const sessionStart = Date.now();
  const wantSnapshot = isReconnect || cfg.resync;
  let openedAt = 0;
  let readyAt = 0;
  let snapshotAt = 0;
  let clicksStarted = false;
  let clicksDone = 0;
  let awaitingClick = false;
  let clickSentAt = 0;
  let clickToken = 0;
  let finished = false;
  let reported = false;
  let failed = false;

  wsSessions.add(1);

  function report(isFailed) {
    if (reported) {
      return;
    }
    reported = true;
    wsSessionMs.add(Date.now() - sessionStart);
    wsSessionErrors.add(isFailed);
  }

  const url = wsUrl(cfg, route, makeWid(isReconnect));
  try {
    ws.connect(
      url,
      {
        headers: { Origin: cfg.origin },
        tags: { route, reconnect: String(isReconnect) },
      },
      (socket) => {
        function finish() {
          if (finished) {
            return;
          }
          finished = true;
          report(failed);
          socket.close();
        }

        function sendClick() {
          if (finished) {
            return;
          }
          awaitingClick = true;
          clickSentAt = Date.now();
          const token = ++clickToken;
          sendBatch(socket, encodePointerUp(targetId, 0, 0));
          socket.setTimeout(() => {
            if (!finished && awaitingClick && clickToken === token) {
              awaitingClick = false;
              failed = true;
              wsClickFailures.add(1);
              finish();
            }
          }, cfg.clickTimeoutMs);
        }

        function startClicks() {
          if (finished) {
            return;
          }
          if (cfg.clicks === 0) {
            finish();
            return;
          }
          sendClick();
        }

        function maybeStartClicks() {
          if (clicksStarted || finished) {
            return;
          }
          if (readyAt === 0) {
            return;
          }
          // On a reconnect the retained tree is replaced by the RESYNC snapshot;
          // wait for it so the first click targets the live session's nodes.
          if (wantSnapshot && snapshotAt === 0) {
            return;
          }
          clicksStarted = true;
          // Give an embedded proxy (`/` -> `/ad`) a moment to wire its origin
          // connection before the first event; a real user does not click instantly.
          socket.setTimeout(startClicks, cfg.firstClickDelayMs);
        }

        socket.on('open', () => {
          openedAt = Date.now();
          wsConnectMs.add(openedAt - sessionStart);
          sendBatch(
            socket,
            encodeEnvironment(cfg.viewportWidth, cfg.viewportHeight, route),
          );
          // The DOM client re-reports each fit slot's current index on open.
          // Without this the server emits every candidate, including a lazy
          // list repeated once per branch.
          if (fit) {
            sendBatch(
              socket,
              encodeFittedChanged(fit.target, fitIndex(fit, cfg.viewportWidth)),
            );
          }
          sendBatch(socket, encodePing());
          if (wantSnapshot) {
            sendBatch(socket, encodeResync());
          }
          socket.setInterval(() => {
            if (!finished) {
              sendBatch(socket, encodePing());
            }
          }, 5000);
          socket.setTimeout(() => {
            if (!finished) {
              failed = true;
              finish();
            }
          }, cfg.sessionTimeoutMs);
          if (wantSnapshot) {
            // A malformed/empty tree could omit the snapshot; do not stall forever.
            socket.setTimeout(() => {
              if (!clicksStarted && !finished && readyAt > 0 && snapshotAt === 0) {
                clicksStarted = true;
                socket.setTimeout(startClicks, cfg.firstClickDelayMs);
              }
            }, cfg.clickTimeoutMs);
          }
        });

        socket.on('binaryMessage', (data) => {
          let batch;
          try {
            batch = parseBatch(toBytes(data));
          } catch (e) {
            failed = true;
            return;
          }

          if (wantSnapshot && snapshotAt === 0 && batch.opcodes.length > 1) {
            const structural = batch.opcodes.some(
              (op) => op.category === 1 || op.category === 2,
            );
            if (structural) {
              snapshotAt = Date.now();
              wsSnapshotMs.add(snapshotAt - openedAt);
              maybeStartClicks();
            }
          }

          if (hasPong(batch) && readyAt === 0) {
            readyAt = Date.now();
            wsReadyMs.add(readyAt - openedAt);
            maybeStartClicks();
          }

          if (awaitingClick && hasSetText(batch)) {
            const values = setTextValues(batch);
            if (clickMatches(route, values, clicksDone + 1)) {
              awaitingClick = false;
              clicksDone++;
              wsClickRttMs.add(Date.now() - clickSentAt);
              wsClickFailures.add(0);
              if (clicksDone < cfg.clicks) {
                socket.setTimeout(sendClick, cfg.thinkMs);
              } else {
                finish();
              }
            }
          }
        });

        socket.on('error', () => {
          if (!finished) {
            failed = true;
            finish();
          }
        });

        socket.on('close', () => {
          if (!finished) {
            failed = true;
            finished = true;
            report(true);
          }
        });
      },
    );
  } catch (e) {
    failed = true;
    report(true);
  }

  // If ws.connect returned without the callback (e.g. a handshake failure that
  // did not throw), make sure the attempt is still counted exactly once.
  report(failed);
}

export function assets(data) {
  const cfg = data.cfg;
  const assets = data.assets || {};
  const targets = [
    assets.domRenderer,
    assets.baseCss,
    assets.cover,
  ].filter((value) => typeof value === 'string' && value.length > 0);

  for (const path of targets) {
    const res = http.get(absoluteUrl(cfg.target, path), {
      tags: { op: 'asset' },
      responseType: 'none',
      timeout: '15s',
    });
    check(res, { 'asset is 200/304': (r) => r.status === 200 || r.status === 304 });
  }

  if (assets.audio) {
    const res = http.get(absoluteUrl(cfg.target, assets.audio), {
      headers: { Range: 'bytes=0-1023' },
      tags: { op: 'asset', kind: 'audio-range' },
      responseType: 'none',
      timeout: '15s',
    });
    check(res, { 'audio range is 206/200': (r) => r.status === 206 || r.status === 200 });
  }

  sleep(1);
}

function metricValue(data, name, stat) {
  const metric = data.metrics[name];
  if (!metric || !metric.values) {
    return null;
  }
  const value = metric.values[stat];
  return value === undefined ? null : value;
}

function formatMetric(data, name, stat, suffix, displayName) {
  const value = metricValue(data, name, stat);
  const label = displayName || name;
  if (value === null || !Number.isFinite(value)) {
    return label + ' n/a';
  }
  const rounded = Math.round(value * 100) / 100;
  return label + ' ' + stat + '=' + rounded + (suffix || '');
}

export function handleSummary(data) {
  const ssrMetric = data.metrics['http_req_duration{op:ssr}']
    ? 'http_req_duration{op:ssr}'
    : 'http_req_duration';
  const lines = [
    '',
    'Pathland load test summary',
    '  ' + formatMetric(data, ssrMetric, 'p(95)', 'ms', 'ssr_duration'),
    '  ' + formatMetric(data, ssrMetric, 'p(99)', 'ms', 'ssr_duration'),
    '  ' + formatMetric(data, 'ws_connect_ms', 'p(95)', 'ms'),
    '  ' + formatMetric(data, 'ws_ready_ms', 'p(95)', 'ms'),
    '  ' + formatMetric(data, 'ws_snapshot_ms', 'p(95)', 'ms'),
    '  ' + formatMetric(data, 'ws_click_rtt_ms', 'p(95)', 'ms'),
    '  ' + formatMetric(data, 'ws_click_rtt_ms', 'p(99)', 'ms'),
    '  ' + formatMetric(data, 'ws_session_ms', 'p(95)', 'ms'),
    '  ' + formatMetric(data, 'checks', 'rate'),
    '  ' + formatMetric(data, 'http_req_failed', 'rate'),
    '  ' + formatMetric(data, 'ws_session_errors', 'rate'),
    '  ' + formatMetric(data, 'ws_click_failures', 'rate'),
    '  ' + formatMetric(data, 'ws_sessions_total', 'count'),
    '',
  ];
  return {
    'loadtest-summary.json': JSON.stringify(data, null, 2),
    stdout: lines.join('\n'),
  };
}
