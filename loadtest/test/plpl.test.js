// Byte-for-byte checks against spec/CONFORMANCE.md. Run with `node --test`.
import test from 'node:test';
import assert from 'node:assert/strict';

import {
  CATEGORY,
  COMMAND,
  encodeEnvironment,
  encodeFittedChanged,
  encodePing,
  encodePointerUp,
  encodeResync,
  hasPong,
  hasSetText,
  parseBatch,
  stringAt,
} from '../lib/plpl.js';

function hex(bytes) {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

test('META:RESYNC matches CONFORMANCE vector 16', () => {
  assert.equal(
    hex(encodeResync()),
    '4c504c50010001000000000001000000' +
      '04030000000000000000000000000000' +
      '00000000',
  );
});

test('META:PING matches CONFORMANCE vector 16a', () => {
  assert.equal(
    hex(encodePing()),
    '4c504c50010000000000000001000000' +
      '04040000000000000000000000000000' +
      '00000000',
  );
});

test('EVENT:POINTER_UP matches CONFORMANCE vector 10', () => {
  assert.equal(
    hex(encodePointerUp(5, 10.0, 20.0)),
    '4c504c50010000000000000001000000' +
      '0303000005000000000020410000a041' +
      '00000000',
  );
});

test('EVENT:FIT_CHANGED encodes the slot target and candidate index', () => {
  assert.equal(
    hex(encodeFittedChanged(2, 2)),
    '4c504c50010000000000000001000000' +
      '03130000020000000000004000000000' +
      '00000000',
  );
});

test('META:ENVIRONMENT matches CONFORMANCE vectors 30 + 31', () => {
  const batch = encodeEnvironment(800.0, -1, '/users/42');
  assert.equal(
    hex(batch),
    '4c504c50010001000000000002000000' +
      '04020000010000000000484400000000' +
      '04020000030000000000000000000000' +
      '0d000000090000002f75736572732f3432',
  );
});

test('parseBatch round-trips opcodes and the route string', () => {
  const batch = parseBatch(encodeEnvironment(800.0, -1, '/users/42'));
  assert.equal(batch.version, 1);
  assert.equal(batch.flags, 1); // HOST_TO_GUEST
  assert.equal(batch.opcodes.length, 2);
  assert.equal(batch.opcodes[0].category, CATEGORY.META);
  assert.equal(batch.opcodes[0].command, COMMAND.META_ENVIRONMENT);
  assert.equal(batch.opcodes[1].a, 0x0003); // ROUTE
  assert.equal(stringAt(batch, batch.opcodes[1].b), '/users/42');
});

test('heartbeat and delta detectors', () => {
  assert.equal(hasPong(parseBatch(encodePing())), false);
  assert.equal(
    hasPong(parseBatch(new Uint8Array([
      0x4c, 0x50, 0x4c, 0x50, 0x01, 0x00, 0x01, 0x00,
      0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
      0x04, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
      0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
      0x00, 0x00, 0x00, 0x00,
    ]))),
    true,
  );
  assert.equal(hasSetText(parseBatch(encodePing())), false);
});
