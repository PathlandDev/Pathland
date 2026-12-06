// Small SSR-markup helpers. SSR is deterministic for a given view, so we read
// the event target ids and the content-hashed asset names once in `setup()`
// instead of parsing every response body.

/** The `data-pathland-id` of the `<button>` that contains `label`, or null. */
export function findButtonId(html, label) {
  if (!html) {
    return null;
  }
  const labelAt = html.indexOf(label);
  if (labelAt < 0) {
    return null;
  }
  const buttonAt = html.lastIndexOf('<button', labelAt);
  if (buttonAt < 0) {
    return null;
  }
  const tagEnd = html.indexOf('>', buttonAt);
  if (tagEnd < 0) {
    return null;
  }
  const tag = html.slice(buttonAt, tagEnd + 1);
  const match = /data-pathland-id="(\d+)"/.exec(tag);
  return match ? Number.parseInt(match[1], 10) : null;
}

/**
 * The root `VIEW_THAT_FITS` slot's id + candidate thresholds, when the page has
 * one. The DOM client re-reports the selected index as `FIT_CHANGED` on open;
 * without it the server emits every fit candidate (and each candidate's lazy
 * list), tripling a session's data. Parsing it keeps the load test browser-like.
 */
export function findFit(html) {
  if (!html) {
    return null;
  }
  const tag = /<div[^>]*class="pathland-ftf"[^>]*>/.exec(html);
  if (!tag) {
    return null;
  }
  const id = /data-pathland-id="(\d+)"/.exec(tag[0]);
  const fit = /data-pathland-fit="([^"]*)"/.exec(tag[0]);
  if (!id || !fit) {
    return null;
  }
  const thresholds = fit[1]
    .split(',')
    .map((value) => Number.parseFloat(value))
    .filter((value) => Number.isFinite(value));
  if (thresholds.length === 0) {
    return null;
  }
  return { target: Number.parseInt(id[1], 10), thresholds };
}

/** The fit candidate index for a viewport width (the largest threshold reached). */
export function fitIndex(fit, width) {
  if (!fit) {
    return 0;
  }
  let index = 0;
  for (let i = 0; i < fit.thresholds.length; i++) {
    if (width >= fit.thresholds[i]) {
      index = i;
    }
  }
  return index;
}

/**
 * Content-hashed assets referenced by the page. The browser fetches these once;
 * an `assets` scenario exercises them at low rate without distorting sessions.
 */
export function findAssets(html) {
  const assets = {};
  if (!html) {
    return assets;
  }
  const script = /src="([^"]*\/_pathland\/dom-renderer-[^"]+\.js)"/.exec(html);
  if (script) {
    assets.domRenderer = script[1];
  }
  const css = /href="([^"]*\/_pathland\/base-[^"]+\.css)"/.exec(html);
  if (css) {
    assets.baseCss = css[1];
  }
  const cover = /(\/_pathland\/assets\/albumart\/[^"']+\.(?:jpg|jpeg|png|webp))/.exec(html);
  if (cover) {
    assets.cover = cover[1];
  }
  const audio = /(\/_pathland\/assets\/audio\/[^"']+\.mp3)/.exec(html);
  if (audio) {
    assets.audio = audio[1];
  }
  return assets;
}
