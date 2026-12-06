// Prometheus text parsing for the optional server-side before/after snapshot.
// The demo exposes /q/metrics; we report deltas as context, never as thresholds.

export const SERVER_METRICS = [
  'pathland_sessions_opened_total',
  'pathland_sessions_closed_total',
  'pathland_sessions_active',
  'pathland_events_received_total',
  'pathland_resync_requested_total',
  'pathland_batches_sent_total',
  'pathland_frames_sent_total',
  'pathland_bytes_sent_total',
  'pathland_inbound_dropped_total',
  'pathland_ws_failures_total',
];

/** Sum every sample of each metric family (drops labels; tags are bounded here). */
export function parsePrometheus(text) {
  const values = {};
  const lines = String(text || '').split('\n');
  for (const raw of lines) {
    const line = raw.trim();
    if (!line || line.charAt(0) === '#') {
      continue;
    }
    const split = line.lastIndexOf(' ');
    if (split < 0) {
      continue;
    }
    let name = line.slice(0, split).trim();
    const value = Number.parseFloat(line.slice(split + 1).trim());
    if (!Number.isFinite(value)) {
      continue;
    }
    const brace = name.indexOf('{');
    if (brace >= 0) {
      name = name.slice(0, brace);
    }
    values[name] = (values[name] || 0) + value;
  }
  return values;
}

export function diffMetrics(before, after, names = SERVER_METRICS) {
  const delta = {};
  if (!before || !after) {
    return delta;
  }
  for (const name of names) {
    if (Object.prototype.hasOwnProperty.call(after, name)) {
      delta[name] = after[name] - (before[name] || 0);
    }
  }
  return delta;
}
