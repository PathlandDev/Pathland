// Load-test configuration and k6 option profiles.
//
// k6 exposes `__ENV` (populated by `-e NAME=value` / the wrapper script);
// Node's `process.env` is used only by the codec unit tests.

function envSource() {
  if (typeof __ENV !== 'undefined') {
    return __ENV;
  }
  if (typeof process !== 'undefined' && process.env) {
    return process.env;
  }
  return {};
}

function envValue(name, fallback) {
  const source = envSource();
  const value = source[name];
  return value === undefined || value === '' ? fallback : value;
}

function intEnv(name, fallback) {
  const value = Number.parseInt(envValue(name, ''), 10);
  return Number.isFinite(value) ? value : fallback;
}

function boolEnv(name, fallback) {
  const value = String(envValue(name, fallback)).toLowerCase();
  return value === '1' || value === 'true' || value === 'yes' || value === 'on';
}

function listEnv(name, fallback) {
  const raw = envValue(name, fallback);
  const items = String(raw)
    .split(',')
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
  return items.length > 0 ? items : ['/'];
}

function stripTrailingSlash(url) {
  return url.replace(/\/+$/, '');
}

const DEFAULT_ROUTE_MIX = '/,/,/,/,/,/,/ad,/kotlin';

export const PROFILES = ['smoke', 'stress', 'soak'];

export function loadConfig() {
  const target = stripTrailingSlash(
    envValue('TARGET', 'https://demo.pathland.dev'),
  );
  const profile = String(envValue('PROFILE', 'stress')).toLowerCase();
  return {
    target,
    profile: PROFILES.includes(profile) ? profile : 'stress',
    maxVus: Math.max(1, intEnv('MAX_VUS', 150)),
    clicks: Math.max(0, intEnv('CLICKS', 3)),
    thinkMs: Math.max(0, intEnv('THINK_MS', 500)),
    firstClickDelayMs: Math.max(0, intEnv('FIRST_CLICK_DELAY_MS', 300)),
    clickTimeoutMs: Math.max(100, intEnv('CLICK_TIMEOUT_MS', 4000)),
    sessionTimeoutMs: Math.max(1000, intEnv('SESSION_TIMEOUT_MS', 20000)),
    resync: boolEnv('RESYNC', false),
    reconnectEvery: Math.max(0, intEnv('RECONNECT_EVERY', 10)),
    metrics: boolEnv('METRICS', true),
    origin: envValue('ORIGIN', target),
    routeMix: listEnv('ROUTE_MIX', DEFAULT_ROUTE_MIX),
    viewportWidth: Math.max(1, intEnv('VIEWPORT_WIDTH', 1280)),
    viewportHeight: Math.max(1, intEnv('VIEWPORT_HEIGHT', 800)),
  };
}

function durationMs(duration) {
  const match = /^(\d+)(ms|s|m|h)$/.exec(String(duration));
  if (!match) {
    throw new Error('unsupported stage duration: ' + duration);
  }
  const value = Number.parseInt(match[1], 10);
  switch (match[2]) {
    case 'ms':
      return value;
    case 's':
      return value * 1000;
    case 'm':
      return value * 60 * 1000;
    case 'h':
      return value * 60 * 60 * 1000;
    default:
      throw new Error('unsupported stage duration: ' + duration);
  }
}

export function totalDuration(stages) {
  const total = stages.reduce((sum, stage) => sum + durationMs(stage.duration), 0);
  return Math.max(1, Math.round(total / 1000)) + 's';
}

function stageProfile(profile, maxVus) {
  if (profile === 'smoke') {
    return [
      { duration: '10s', target: Math.min(2, maxVus) },
      { duration: '20s', target: Math.min(5, maxVus) },
      { duration: '10s', target: 0 },
    ];
  }
  if (profile === 'soak') {
    return [
      { duration: '1m', target: Math.min(10, maxVus) },
      { duration: '28m', target: Math.min(10, maxVus) },
      { duration: '1m', target: 0 },
    ];
  }
  const low = Math.max(1, Math.round(maxVus * 0.13));
  const mid = Math.max(low + 1, Math.round(maxVus * 0.33));
  const high = Math.max(mid + 1, Math.round(maxVus * 0.66));
  return [
    { duration: '1m', target: Math.min(low, maxVus) },
    { duration: '2m', target: Math.min(mid, maxVus) },
    { duration: '2m', target: Math.min(high, maxVus) },
    { duration: '3m', target: maxVus },
    { duration: '1m', target: 0 },
  ];
}

function profileThresholds(profile) {
  if (profile === 'smoke') {
    return {
      checks: ['rate>0.99'],
      'http_req_failed': ['rate<0.01'],
      'http_req_duration{op:ssr}': ['p(95)<1500', 'p(99)<3000'],
      ws_connect_ms: ['p(95)<1000'],
      ws_ready_ms: ['p(95)<1000'],
      ws_click_rtt_ms: ['p(95)<800', 'p(99)<1500'],
      ws_session_errors: ['rate<0.01'],
      ws_click_failures: ['rate<0.01'],
    };
  }
  if (profile === 'soak') {
    return {
      checks: ['rate>0.98'],
      'http_req_failed': ['rate<0.02'],
      ws_session_errors: ['rate<0.02'],
      ws_click_failures: ['rate<0.02'],
    };
  }
  // Stress is meant to find the breaking point: keep only a coarse guard so a
  // catastrophic failure is visible without aborting the ramp early.
  return {
    'http_req_failed': ['rate<0.25'],
    ws_session_errors: ['rate<0.25'],
  };
}

export function buildOptions(cfg) {
  const stages = stageProfile(cfg.profile, cfg.maxVus);
  const duration = totalDuration(stages);
  return {
    scenarios: {
      journey: {
        executor: 'ramping-vus',
        exec: 'journey',
        startVUs: 0,
        stages,
        gracefulRampDown: '30s',
        tags: { scenario: 'journey' },
      },
      assets: {
        executor: 'constant-vus',
        exec: 'assets',
        vus: 1,
        duration,
        gracefulStop: '10s',
        tags: { scenario: 'assets' },
      },
    },
    thresholds: profileThresholds(cfg.profile),
    summaryTrendStats: ['avg', 'min', 'med', 'p(90)', 'p(95)', 'p(99)', 'max'],
    tags: { test: 'pathland-loadtest' },
  };
}

export function routeFor(cfg, index) {
  const mix = cfg.routeMix;
  return mix[Math.abs(index) % mix.length];
}

export function absoluteUrl(target, path) {
  if (/^https?:\/\//i.test(path)) {
    return path;
  }
  return stripTrailingSlash(target) + (path.startsWith('/') ? path : '/' + path);
}

/** The app's WS endpoint: `{base}/_pathland/ws` (root) or `{mount}/_pathland/ws` (mounted app). */
export function wsUrl(cfg, route, wid) {
  const wsBase = cfg.target.replace(/^http/i, 'ws');
  const path = route === '/' ? '/_pathland/ws' : route + '/_pathland/ws';
  return wsBase + path + '?wid=' + encodeURIComponent(wid);
}
