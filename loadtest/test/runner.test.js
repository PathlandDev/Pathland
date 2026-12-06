// Regression tests for scripts/loadtest.sh runner selection.
//
// A native k6 run must exit the wrapper; it must NOT fall through to the Docker
// fallback after k6 finishes. The Docker fallback must only run when k6 is absent.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  chmodSync,
  mkdtempSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('../../', import.meta.url));
const wrapper = join(repoRoot, 'scripts', 'loadtest.sh');

function commandPath(name) {
  const result = spawnSync('/bin/sh', ['-c', 'command -v ' + name], {
    encoding: 'utf8',
    env: process.env,
  });
  return result.stdout.trim();
}

function makeBinDir(stubs) {
  const dir = mkdtempSync(join(tmpdir(), 'pathland-loadtest-runner-'));
  for (const [name, output] of Object.entries(stubs)) {
    const file = join(dir, name);
    writeFileSync(file, '#!/bin/sh\nprintf \'%s\\n\' ' + JSON.stringify(output) + '\nexit 0\n');
    chmodSync(file, 0o755);
  }
  // PATH is intentionally just the stub dir, so the wrapper's `dirname` call
  // still resolves while any installed real k6/docker is hidden.
  const dirname = commandPath('dirname');
  if (dirname) {
    symlinkSync(dirname, join(dir, 'dirname'));
  }
  return dir;
}

function runWrapper(binDir) {
  return spawnSync('/bin/bash', [wrapper], {
    cwd: repoRoot,
    env: {
      PATH: binDir,
      HOME: process.env.HOME || '',
      TARGET: 'http://localhost:8080',
      PROFILE: 'smoke',
      DRY_RUN: 'no',
    },
    encoding: 'utf8',
    timeout: 10000,
  });
}

test('native k6 runs once and does not fall through to Docker', () => {
  const binDir = makeBinDir({ k6: 'K6_RAN', docker: 'DOCKER_RAN' });
  try {
    const result = runWrapper(binDir);
    const output = String(result.stdout || '') + String(result.stderr || '');
    assert.equal(result.status, 0, output);
    assert.match(output, /K6_RAN/);
    assert.doesNotMatch(output, /DOCKER_RAN/);
  } finally {
    rmSync(binDir, { recursive: true, force: true });
  }
});

test('Docker fallback runs only when k6 is absent', () => {
  const binDir = makeBinDir({ docker: 'DOCKER_RAN' });
  try {
    const result = runWrapper(binDir);
    const output = String(result.stdout || '') + String(result.stderr || '');
    assert.equal(result.status, 0, output);
    assert.match(output, /DOCKER_RAN/);
    assert.doesNotMatch(output, /K6_RAN/);
  } finally {
    rmSync(binDir, { recursive: true, force: true });
  }
});
