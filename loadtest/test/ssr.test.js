import test from 'node:test';
import assert from 'node:assert/strict';

import { findButtonId, findFit, fitIndex } from '../lib/ssr.js';

test('findFit reads the fit slot id and thresholds from SSR markup', () => {
  const html =
    '<div data-pathland-id="2" data-pathland-fit="0,960,1200" ' +
    'class="pathland-ftf" data-pathland-fit-cands="3" role="main">';
  const fit = findFit(html);
  assert.deepEqual(fit, { target: 2, thresholds: [0, 960, 1200] });
  assert.equal(findFit('<div>no fit here</div>'), null);
});

test('fitIndex picks the largest reached threshold', () => {
  const fit = { target: 2, thresholds: [0, 960, 1200] };
  assert.equal(fitIndex(fit, 800), 0);
  assert.equal(fitIndex(fit, 960), 1);
  assert.equal(fitIndex(fit, 1199), 1);
  assert.equal(fitIndex(fit, 1200), 2);
  assert.equal(fitIndex(fit, 1600), 2);
});

test('findButtonId finds the button that contains the label', () => {
  const html =
    '<div><button data-pathland-id="6" tabindex="0">' +
    '<span data-pathland-id="7">Increment</span></button></div>';
  assert.equal(findButtonId(html, 'Increment'), 6);
  assert.equal(findButtonId(html, 'Missing'), null);
});
