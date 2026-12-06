// Minimal PLPL batch codec for the Pathland load test.
//
// This is intentionally standalone (k6 runs plain JS and cannot import the
// TypeScript DOM client directly). Every constant and byte layout mirrors
// `spec/OPCODE.md`; `loadtest/test/plpl.test.js` pins the encoders against the
// golden vectors in `spec/CONFORMANCE.md` so they cannot silently drift.

export const MAGIC = 0x504c504c; // "PLPL" little-endian
export const VERSION = 1;
export const HEADER_SIZE = 16;
export const OPCODE_SIZE = 16;

export const CATEGORY = Object.freeze({
  TREE: 0x01,
  PARAMETER: 0x02,
  EVENT: 0x03,
  META: 0x04,
});

export const COMMAND = Object.freeze({
  PARAMETER_SET_TEXT: 0x03,
  EVENT_POINTER_UP: 0x03,
  EVENT_FIT_CHANGED: 0x13,
  META_ENVIRONMENT: 0x02,
  META_RESYNC: 0x03,
  META_PING: 0x04,
  META_PONG: 0x05,
});

export const ENVIRONMENT_FIELD = Object.freeze({
  VIEWPORT_WIDTH: 0x0001,
  VIEWPORT_HEIGHT: 0x0002,
  ROUTE: 0x0003,
});

export const BATCH_FLAGS = Object.freeze({
  GUEST_TO_HOST: 0x0000,
  HOST_TO_GUEST: 0x0001,
});

export function f32bits(value) {
  const buffer = new ArrayBuffer(4);
  const view = new DataView(buffer);
  view.setFloat32(0, value, true);
  return view.getUint32(0, true);
}

function opcode(category, command, flags, a, b, c) {
  return { category, command, flags, a, b, c };
}

function writeU16(view, offset, value) {
  view.setUint16(offset, value & 0xffff, true);
}

function writeU32(view, offset, value) {
  view.setUint32(offset, value >>> 0, true);
}

function writeOpcode(view, offset, op) {
  view.setUint8(offset, op.category & 0xff);
  view.setUint8(offset + 1, op.command & 0xff);
  writeU16(view, offset + 2, op.flags);
  writeU32(view, offset + 4, op.a);
  writeU32(view, offset + 8, op.b);
  writeU32(view, offset + 12, op.c);
}

/** Encode a self-contained PLPL batch (`[header][opcodes…][stringsLen][strings…]`). */
export function encodeBatch(opcodes, options = {}) {
  const flags = options.flags >>> 0;
  const sequence = options.sequence >>> 0;
  const strings = options.strings || new Uint8Array(0);
  const out = new Uint8Array(
    HEADER_SIZE + opcodes.length * OPCODE_SIZE + 4 + strings.length,
  );
  const view = new DataView(out.buffer);
  writeU32(view, 0, MAGIC);
  writeU16(view, 4, VERSION);
  writeU16(view, 6, flags);
  writeU32(view, 8, sequence);
  writeU32(view, 12, opcodes.length);
  let offset = HEADER_SIZE;
  for (const op of opcodes) {
    writeOpcode(view, offset, op);
    offset += OPCODE_SIZE;
  }
  writeU32(view, offset, strings.length);
  out.set(strings, offset + 4);
  return out;
}

/** `META::ENVIRONMENT` (viewport + route) — the DOM client's first message. */
export function encodeEnvironment(width, height, route) {
  const routeBytes = utf8Encode(route == null ? '' : route);
  const opcodes = [];
  if (width > 0) {
    opcodes.push(
      opcode(CATEGORY.META, COMMAND.META_ENVIRONMENT, 0,
        ENVIRONMENT_FIELD.VIEWPORT_WIDTH, f32bits(width), 0),
    );
  }
  if (height > 0) {
    opcodes.push(
      opcode(CATEGORY.META, COMMAND.META_ENVIRONMENT, 0,
        ENVIRONMENT_FIELD.VIEWPORT_HEIGHT, f32bits(height), 0),
    );
  }
  opcodes.push(
    opcode(CATEGORY.META, COMMAND.META_ENVIRONMENT, 0,
      ENVIRONMENT_FIELD.ROUTE, 0, 0),
  );
  const strings = new Uint8Array(4 + routeBytes.length);
  new DataView(strings.buffer).setUint32(0, routeBytes.length, true);
  strings.set(routeBytes, 4);
  return encodeBatch(opcodes, { flags: BATCH_FLAGS.HOST_TO_GUEST, strings });
}

/** `META::RESYNC` (host → guest): request a full snapshot. */
export function encodeResync() {
  return encodeBatch(
    [opcode(CATEGORY.META, COMMAND.META_RESYNC, 0, 0, 0, 0)],
    { flags: BATCH_FLAGS.HOST_TO_GUEST },
  );
}

/** `META::PING` (guest → host): transport-liveness heartbeat probe. */
export function encodePing() {
  return encodeBatch(
    [opcode(CATEGORY.META, COMMAND.META_PING, 0, 0, 0, 0)],
    { flags: BATCH_FLAGS.GUEST_TO_HOST },
  );
}

/** `EVENT::POINTER_UP` (guest → host): a tap/click on `targetId`. */
export function encodePointerUp(targetId, x, y) {
  return encodeBatch(
    [opcode(CATEGORY.EVENT, COMMAND.EVENT_POINTER_UP, 0, targetId, f32bits(x), f32bits(y))],
    { flags: BATCH_FLAGS.GUEST_TO_HOST },
  );
}

/** `EVENT::FIT_CHANGED` (guest → host): a `VIEW_THAT_FITS` slot's selected index. */
export function encodeFittedChanged(targetId, index) {
  return encodeBatch(
    [opcode(CATEGORY.EVENT, COMMAND.EVENT_FIT_CHANGED, 0, targetId, f32bits(index), 0)],
    { flags: BATCH_FLAGS.GUEST_TO_HOST },
  );
}

/** Normalize k6's binary-message payload (ArrayBuffer or typed array) to bytes. */
export function toBytes(data) {
  if (data instanceof Uint8Array) {
    return data;
  }
  if (data instanceof ArrayBuffer) {
    return new Uint8Array(data);
  }
  if (ArrayBuffer.isView(data)) {
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  }
  if (data && data.buffer instanceof ArrayBuffer) {
    return new Uint8Array(data.buffer, data.byteOffset || 0, data.byteLength || data.buffer.byteLength);
  }
  throw new Error('unsupported binary message payload');
}

/** Decode a PLPL batch. Throws on truncation/bad magic/unsupported version. */
export function parseBatch(input) {
  const bytes = toBytes(input);
  if (bytes.length < HEADER_SIZE) {
    throw new Error('batch truncated');
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (view.getUint32(0, true) !== MAGIC) {
    throw new Error('bad batch magic');
  }
  const version = view.getUint16(4, true);
  if (version !== VERSION) {
    throw new Error('unsupported batch version ' + version);
  }
  const flags = view.getUint16(6, true);
  const sequence = view.getUint32(8, true);
  const count = view.getUint32(12, true);
  const opcodesEnd = HEADER_SIZE + count * OPCODE_SIZE;
  if (count > (1 << 16) || opcodesEnd + 4 > bytes.length) {
    throw new Error('batch truncated (opcodes)');
  }
  const opcodes = new Array(count);
  for (let i = 0; i < count; i++) {
    const at = HEADER_SIZE + i * OPCODE_SIZE;
    opcodes[i] = {
      category: view.getUint8(at),
      command: view.getUint8(at + 1),
      flags: view.getUint16(at + 2, true),
      a: view.getUint32(at + 4, true),
      b: view.getUint32(at + 8, true),
      c: view.getUint32(at + 12, true),
    };
  }
  const stringsLen = view.getUint32(opcodesEnd, true);
  const stringsStart = opcodesEnd + 4;
  if (stringsLen > (1 << 20) || stringsStart + stringsLen > bytes.length) {
    throw new Error('batch truncated (strings)');
  }
  return {
    version,
    flags,
    sequence,
    opcodes,
    strings: bytes.subarray(stringsStart, stringsStart + stringsLen),
  };
}

/** Read a length-prefixed string (`[u32 length][utf8…]`) from the batch string section. */
export function stringAt(batch, offset) {
  const strings = batch.strings;
  if (offset < 0 || offset + 4 > strings.length) {
    throw new Error('string offset out of bounds');
  }
  const view = new DataView(strings.buffer, strings.byteOffset, strings.byteLength);
  const len = view.getUint32(offset, true);
  const start = offset + 4;
  if (start + len > strings.length) {
    throw new Error('string length out of bounds');
  }
  return utf8Decode(strings.subarray(start, start + len));
}

export function hasPong(batch) {
  return batch.opcodes.some(
    (op) => op.category === CATEGORY.META && op.command === COMMAND.META_PONG,
  );
}

export function hasSetText(batch) {
  return batch.opcodes.some(
    (op) => op.category === CATEGORY.PARAMETER && op.command === COMMAND.PARAMETER_SET_TEXT,
  );
}

/** Every `SET_TEXT` value in a batch (decoded from the string section). */
export function setTextValues(batch) {
  const values = [];
  for (const op of batch.opcodes) {
    if (op.category === CATEGORY.PARAMETER && op.command === COMMAND.PARAMETER_SET_TEXT) {
      try {
        values.push(stringAt(batch, op.b));
      } catch (e) {
        // A missing/short string section is a protocol error; let the caller's
        // click assertion fail rather than throwing from the message handler.
      }
    }
  }
  return values;
}

function utf8Encode(text) {
  const bytes = [];
  for (let i = 0; i < text.length; i++) {
    let cp = text.codePointAt(i);
    if (cp > 0xffff) {
      i++;
    }
    if (cp < 0x80) {
      bytes.push(cp);
    } else if (cp < 0x800) {
      bytes.push(0xc0 | (cp >> 6), 0x80 | (cp & 0x3f));
    } else if (cp < 0x10000) {
      bytes.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
    } else {
      bytes.push(
        0xf0 | (cp >> 18),
        0x80 | ((cp >> 12) & 0x3f),
        0x80 | ((cp >> 6) & 0x3f),
        0x80 | (cp & 0x3f),
      );
    }
  }
  return new Uint8Array(bytes);
}

function utf8Decode(bytes) {
  let text = '';
  for (let i = 0; i < bytes.length;) {
    const b0 = bytes[i++];
    if (b0 < 0x80) {
      text += String.fromCharCode(b0);
    } else if (b0 < 0xe0) {
      const b1 = bytes[i++];
      text += String.fromCharCode(((b0 & 0x1f) << 6) | (b1 & 0x3f));
    } else if (b0 < 0xf0) {
      const b1 = bytes[i++];
      const b2 = bytes[i++];
      text += String.fromCharCode(((b0 & 0x0f) << 12) | ((b1 & 0x3f) << 6) | (b2 & 0x3f));
    } else {
      const b1 = bytes[i++];
      const b2 = bytes[i++];
      const b3 = bytes[i++];
      const cp = ((b0 & 0x07) << 18) | ((b1 & 0x3f) << 12) | ((b2 & 0x3f) << 6) | (b3 & 0x3f);
      text += String.fromCodePoint(cp);
    }
  }
  return text;
}
