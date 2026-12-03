import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { applyBatch, refreshLazyWindows, resetRenderedOutput, setNodeText, setupMediaElement, updateNavBackButtons, unlockMedia, playMedia, retryPendingPlay, __setMediaLastReported, type DomRenderer } from "../src/apply";
import { clearInFlightRange, markRangeInFlight } from "../src/inFlight";
import { parseBatch } from "../src/plpl";
import {
  CAT_META,
  CAT_PARAMETER,
  CAT_TREE,
  CMD_CREATE_NODE,
  CMD_DELETE_NODE,
  CMD_INSERT_CHILD,
  CMD_MOVE_CHILD,
  CMD_RESET,
  CMD_RESET_THEME,
  CMD_SET_ATTRIBUTED_TEXT,
  CMD_SET_COLOR_SCHEME,
  CMD_SET_DATE,
  CMD_SET_DESIGN_TOKEN,
  CMD_SET_FOCUS,
  CMD_SCROLL_TO_ITEM,
  CMD_SET_PROPERTY,
  CMD_SET_TEXT,
  CMD_SET_WINDOW_METADATA,
  CMD_VISIBLE_RANGE,
  COMPONENT_BUTTON,
  COMPONENT_GRID,
  COMPONENT_LAZY_HGRID,
  COMPONENT_MENU,
  COMPONENT_PROGRESS_VIEW,
  COMPONENT_TEXT,
  COMPONENT_VSTACK,
  COMPONENT_ZSTACK,
  COMPONENT_ICON,
  ALIGN_TOP_TRAILING,
  PROP_ALIGNMENT,
  PROP_MEDIA_CONTROLLER_ID,
  PROP_MEDIA_SOURCE,
  PROP_COLOR,
  PROP_FONT_SIZE,
  PROP_FONT_WEIGHT,
  PROP_FIRST_ITEM_INDEX,
  PROP_GRID_COLUMNS,
  PROP_GRID_ROWS,
  PROP_ICON_NAME,
  PROP_IMAGE_SOURCE,
  PROP_IS_INDETERMINATE,
  PROP_LABEL,
  PROP_LINE_LIMIT,
  PROP_MAX_VALUE,
  PROP_MEDIA_POSITION,
  PROP_MIN_VALUE,
  PROP_NAV_CHROME,
  PROP_PLAYBACK_STATE,
  PROP_NAV_DEPTH,
  PROP_PROGRESS,
  PROP_ROUTE,
  PROP_SELECTED,
  PROP_SPACING,
  PROP_TEXT,
  PROP_ROLE,
  PROP_TEXT_STYLE,
  PROP_VALUE,
  PROP_Z_INDEX,
  ROLE_BANNER,
  ROLE_HEADER,
  TEXT_STYLE_LARGE_TITLE,
  TEXT_STYLE_SUBHEADLINE,
  TEXT_STYLE_TITLE2,
  VAL_DESIGN_TOKEN,
  VAL_F32,
  VAL_STRING,
  VAL_U32,
  VAL_U8,
  WINDOW_DESCRIPTION,
  WINDOW_LOCALE,
  WINDOW_TITLE,
} from "../src/constants";
import { buildBatch, stringEntry } from "./plpl.test";

const f32bits = (v: number): number => new Uint32Array(new Float32Array([v]).buffer)[0] ?? 0;

beforeEach(() => {
  document.head.querySelectorAll("style[data-pathland-tokens]").forEach((s) => s.remove());
});

function renderer(): DomRenderer {
  return { byId: new Map<number, Node>() };
}

/** The lazy icon resolver must not hit the network in these tests. */
function noNetworkIcons() {
  vi.stubGlobal("fetch", async () => ({ ok: false, text: async () => "" }));
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** Drop an SSR-style embedded glyph into the document (what a hydrated page carries). */
function seedGlyph(name: string, inner: string): void {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("class", "pathland-icon");
  svg.setAttribute("data-pathland-icon", name);
  svg.innerHTML = inner;
  document.body.appendChild(svg);
}

describe("media autoplay policy", () => {
  const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

  /** A playback element hydrated from the SSR HTML: the controller node is the
   *  `data-pathland-id` container, and the inner `<video data-pathland-media>`
   *  is its control-less playback element (the real SSR shape). Wired through the
   *  **media element** so the report-id derivation is exercised. */
  function hydratedMedia(id = 1): { media: HTMLMediaElement; element: HTMLElement; r: DomRenderer } {
    const wrapper = document.createElement("div");
    wrapper.setAttribute("data-pathland-id", String(id));
    const media = document.createElement("video");
    media.setAttribute("data-pathland-media", "");
    media.setAttribute("src", "/_pathland/assets/audio/track1.mp3");
    wrapper.appendChild(media);
    document.body.appendChild(wrapper);
    const r = renderer();
    r.byId.set(id, wrapper);
    setupMediaElement(media, r);
    return { media, element: wrapper, r };
  }

  it("keys a controller's media reports to its node id, not 0", async () => {
    // The controller's `<video>` carries no id of its own — reports must resolve
    // the id from the nearest `[data-pathland-id]` ancestor (the controller node),
    // or every MEDIA_TIME_UPDATED goes out as target=0 and progress stalls.
    const wrapper = document.createElement("div");
    wrapper.setAttribute("data-pathland-id", "241");
    const media = document.createElement("video");
    media.setAttribute("data-pathland-media", "");
    media.setAttribute("src", "/_pathland/assets/audio/track1.mp3");
    Object.defineProperty(media, "duration", { value: 120, configurable: true });
    wrapper.appendChild(media);
    document.body.appendChild(wrapper);

    const sent: Uint8Array[] = [];
    const r: DomRenderer = { byId: new Map(), onMediaEvent: (b) => sent.push(b) };
    setupMediaElement(media, r);

    media.dispatchEvent(new Event("durationchange"));
    expect(sent.length).toBe(1);
    // The EVENT opcode's target (A) is the 4th field of the first opcode.
    const view = new DataView(sent[0]!.buffer, sent[0]!.byteOffset);
    const opcodePos = 16; // HEADER_SIZE
    expect(view.getUint32(opcodePos + 4, true)).toBe(241);
  });

  it("retries a play() the autoplay policy blocked, on the next gesture", async () => {
    const media = document.createElement("video");
    document.body.appendChild(media);
    const play = vi
      .fn()
      .mockImplementationOnce(() =>
        Promise.reject(Object.assign(new Error("blocked"), { name: "NotAllowedError" })),
      )
      .mockImplementation(() => Promise.resolve());
    media.play = play as unknown as HTMLMediaElement["play"];

    // The server-driven play arrives outside a gesture: the browser blocks it.
    playMedia(media);
    expect(play).toHaveBeenCalledTimes(1);
    await flush();

    // The next trusted gesture replays it…
    retryPendingPlay();
    expect(play).toHaveBeenCalledTimes(2);
    // …and it is no longer pending.
    retryPendingPlay();
    expect(play).toHaveBeenCalledTimes(2);
  });

  it("logs a non-autoplay play() rejection instead of swallowing it", async () => {
    const media = document.createElement("video");
    document.body.appendChild(media);
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    media.play = vi.fn(() =>
      Promise.reject(Object.assign(new Error("bad"), { name: "NotSupportedError" })),
    ) as unknown as HTMLMediaElement["play"];

    playMedia(media);
    await flush();
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });

  it("unlocks the playback element muted inside a gesture, then restores the mute", async () => {
    const { media } = hydratedMedia();
    let mutedDuringPlay: boolean | null = null;
    media.play = vi.fn(() => {
      mutedDuringPlay = media.muted;
      return Promise.resolve();
    }) as unknown as HTMLMediaElement["play"];

    unlockMedia();
    expect(mutedDuringPlay).toBe(true); // played muted (always permitted)
    await flush();
    expect(media.muted).toBe(false); // mute state restored
  });

  it("does not unlock while the app already wants the element playing", async () => {
    const { media, r } = hydratedMedia();
    const play = vi.fn(() => Promise.resolve());
    media.play = play as unknown as HTMLMediaElement["play"];

    // The app requested playing: a PLAYBACK_STATE apply sets `state.playing`.
    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, ((VAL_U8 << 16) | PROP_PLAYBACK_STATE) >>> 0, 1]], stringEntry("")),
      ),
      r,
    );
    expect(play).toHaveBeenCalledTimes(1); // the app's own play

    unlockMedia();
    await flush();
    expect(play).toHaveBeenCalledTimes(1); // the unlock leaves it alone
  });
});

describe("applyBatch · media", () => {
  it("seeks only on a meaningful MEDIA_POSITION change (no echo interruption)", () => {
    const wrapper = document.createElement("div");
    wrapper.className = "pathland-media";
    wrapper.setAttribute("data-pathland-id", "1");
    wrapper.setAttribute("data-pathland-media", "");
    const audio = document.createElement("audio");
    wrapper.appendChild(audio);
    document.body.appendChild(wrapper);
    const r = renderer();
    r.byId.set(1, wrapper);

    // A near-identical position (a timeupdate echo) must NOT seek the element —
    // even when the network delay means the element's currentTime has advanced
    // past the reported position (the guard compares against the last-reported
    // position, not currentTime).
    setupMediaElement(wrapper, r);
    audio.currentTime = 3.5;
    __setMediaLastReported(audio, 3);
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1,
      ((VAL_F32 << 16) | PROP_MEDIA_POSITION) >>> 0, f32bits(3.1)]], stringEntry(""))), r);
    expect(audio.currentTime).toBe(3.5);

    // A real seek (a user drag) does.
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1,
      ((VAL_F32 << 16) | PROP_MEDIA_POSITION) >>> 0, f32bits(120)]], stringEntry(""))), r);
    expect(audio.currentTime).toBe(120);
  });

  it("resumes playback when the source changes while playing (a skip keeps playing)", () => {
    const wrapper = document.createElement("div");
    wrapper.className = "pathland-media";
    wrapper.setAttribute("data-pathland-id", "1");
    wrapper.setAttribute("data-pathland-media", "");
    const audio = document.createElement("audio");
    wrapper.appendChild(audio);
    document.body.appendChild(wrapper);
    const r = renderer();
    r.byId.set(1, wrapper);

    // App requests playing -> the element plays.
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1,
      ((VAL_U32 << 16) | PROP_PLAYBACK_STATE) >>> 0, 1]], stringEntry(""))), r);
    expect(audio.paused).toBe(false);

    // A source change (skip/auto-advance) resets the element to paused...
    audio.pause();
    // ...and applying the new source resumes playback.
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1,
      ((VAL_STRING << 16) | PROP_MEDIA_SOURCE) >>> 0, 0]], stringEntry("/track2.mp3"))), r);
    expect(audio.paused).toBe(false);
  });

  it("binds a VIDEO surface that precedes its controller (order-independent)", () => {
    // The surface is emitted first: its MEDIA_CONTROLLER_ID references a
    // controller node that does not exist yet. Binding must not depend on
    // emission order — a later MEDIA_SOURCE on the controller completes it
    // (spec/MEDIA.md).
    const surface = document.createElement("div");
    surface.setAttribute("data-pathland-id", "2");
    const surfaceVideo = document.createElement("video");
    surfaceVideo.setAttribute("data-pathland-media", "");
    surface.appendChild(surfaceVideo);
    document.body.appendChild(surface);
    const r = renderer();
    r.byId.set(2, surface);

    // The surface binds to controller 1 (which is not in the tree yet).
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 2,
      ((VAL_U32 << 16) | PROP_MEDIA_CONTROLLER_ID) >>> 0, 1]], stringEntry(""))), r);
    expect(surfaceVideo.src).toBe("");

    // The controller arrives afterwards with its resource.
    const controller = document.createElement("div");
    controller.setAttribute("data-pathland-id", "1");
    controller.setAttribute("data-pathland-media", "");
    const controllerVideo = document.createElement("video");
    controllerVideo.setAttribute("data-pathland-media", "");
    controller.appendChild(controllerVideo);
    document.body.appendChild(controller);
    r.byId.set(1, controller);

    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1,
      ((VAL_STRING << 16) | PROP_MEDIA_SOURCE) >>> 0, 0]], stringEntry("/track9.mp3"))), r);

    // The surface adopted the resource; the controller element carries no audio.
    expect(surfaceVideo.getAttribute("src")).toContain("track9.mp3");
    expect(controllerVideo.muted).toBe(true);
  });

  it("reports MEDIA_TIME_UPDATED at ~30/s (a 33 ms position sampler)", () => {
    vi.useFakeTimers();
    const wrapper = document.createElement("div");
    wrapper.className = "pathland-media";
    wrapper.setAttribute("data-pathland-id", "1");
    wrapper.setAttribute("data-pathland-media", "");
    const audio = document.createElement("audio");
    wrapper.appendChild(audio);
    document.body.appendChild(wrapper);
    const sent: Uint8Array[] = [];
    const r = renderer();
    r.byId.set(1, wrapper);
    r.onMediaEvent = (batch: Uint8Array) => sent.push(batch);

    // Wire the media element and start "playing" (paused=false for the gate).
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1,
      ((VAL_U32 << 16) | PROP_PLAYBACK_STATE) >>> 0, 1]], stringEntry(""))), r);

    // The first sample establishes the baseline report (last 0 → 0.04 s).
    audio.currentTime = 0.04;
    vi.advanceTimersByTime(40);
    expect(sent).toHaveLength(1);

    // A sub-step advance (< ~33 ms of progress) is dropped on the next tick.
    audio.currentTime = 0.05;
    vi.advanceTimersByTime(40);
    expect(sent).toHaveLength(1);

    // A real ~1/30 s step per tick reports again (~30 samples/s).
    audio.currentTime = 0.10;
    vi.advanceTimersByTime(40);
    expect(sent).toHaveLength(2);
  });

  it("removing a media node clears its 30 Hz position sampler", () => {
    vi.useFakeTimers();
    const wrapper = document.createElement("div");
    wrapper.className = "pathland-media";
    wrapper.setAttribute("data-pathland-id", "1");
    wrapper.setAttribute("data-pathland-media", "");
    const audio = document.createElement("audio");
    wrapper.appendChild(audio);
    document.body.appendChild(wrapper);
    const sent: Uint8Array[] = [];
    const r = renderer();
    r.byId.set(1, wrapper);
    r.onMediaEvent = (batch: Uint8Array) => sent.push(batch);
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1,
      ((VAL_U32 << 16) | PROP_PLAYBACK_STATE) >>> 0, 1]], stringEntry(""))), r);

    // Delete the node: the sampler must stop (no reports after deletion,
    // even as the position advances and time passes).
    applyBatch(parseBatch(buildBatch([[CAT_TREE, CMD_DELETE_NODE, 0, 1]])), r);
    audio.currentTime = 5;
    vi.advanceTimersByTime(120);
    expect(sent).toHaveLength(0);
  });
});

describe("applyBatch · STYLE", () => {
  it("applies SET_TEXT to a hydrated span", () => {
    const span = document.createElement("span");
    span.setAttribute("data-pathland-id", "1");
    const r = renderer();
    r.byId.set(1, span);
    const batch = parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_TEXT, 0, 1, 0, 0]], stringEntry("hi!")));
    applyBatch(batch, r);
    expect(span.textContent).toBe("hi!");
  });

  it("applies SET_ATTRIBUTED_TEXT as spans and links", () => {
    const span = document.createElement("span");
    span.setAttribute("data-pathland-id", "1");
    const r = renderer();
    r.byId.set(1, span);

    const text = new TextEncoder().encode("Hi");
    const url = new TextEncoder().encode("x");
    const payload = new Uint8Array(4 + text.length + 4 + 12 + 8 + 4 + 12 + url.length);
    const view = new DataView(payload.buffer);
    let p = 0;
    view.setUint32(p, text.length, true); p += 4;
    payload.set(text, p); p += text.length;
    view.setUint32(p, 1, true); p += 4;
    view.setUint32(p, 0, true); p += 4;
    view.setUint32(p, 2, true); p += 4;
    view.setUint32(p, 1, true); p += 4;
    view.setUint16(p, PROP_FONT_WEIGHT, true); p += 2;
    view.setUint8(p, VAL_F32); p += 1;
    view.setUint8(p, 0); p += 1;
    view.setUint32(p, f32bits(700), true); p += 4;
    view.setUint32(p, 1, true); p += 4;
    view.setUint32(p, 1, true); p += 4;
    view.setUint32(p, 2, true); p += 4;
    view.setUint32(p, url.length, true); p += 4;
    payload.set(url, p);

    const strings = new Uint8Array(4 + payload.length);
    new DataView(strings.buffer).setUint32(0, payload.length, true);
    strings.set(payload, 4);

    applyBatch(
      parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_ATTRIBUTED_TEXT, 0, 1, 0, 0]], strings)),
      r,
    );
    expect(span.textContent).toBe("Hi");
    expect(span.querySelector("span")?.getAttribute("style")).toContain("font-weight:700");
    expect(span.querySelector("a")?.getAttribute("href")).toBe("x");
  });

  it("does not render an unsafe javascript: attributed link", () => {
    const span = document.createElement("span");
    span.setAttribute("data-pathland-id", "1");
    const r = renderer();
    r.byId.set(1, span);

    const text = new TextEncoder().encode("Hi");
    const url = new TextEncoder().encode("javascript:alert(1)");
    const payload = new Uint8Array(4 + text.length + 4 + 4 + 12 + url.length);
    const view = new DataView(payload.buffer);
    let p = 0;
    view.setUint32(p, text.length, true); p += 4;
    payload.set(text, p); p += text.length;
    view.setUint32(p, 0, true); p += 4; // runCount
    view.setUint32(p, 1, true); p += 4; // linkCount
    view.setUint32(p, 0, true); p += 4; // start
    view.setUint32(p, 2, true); p += 4; // end
    view.setUint32(p, url.length, true); p += 4;
    payload.set(url, p);

    const strings = new Uint8Array(4 + payload.length);
    new DataView(strings.buffer).setUint32(0, payload.length, true);
    strings.set(payload, 4);

    applyBatch(
      parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_ATTRIBUTED_TEXT, 0, 1, 0, 0]], strings)),
      r,
    );
    expect(span.textContent).toBe("Hi");
    expect(span.querySelector("a")).toBeNull();
  });

  it("does not apply an unsafe javascript: image source", () => {
    const img = document.createElement("img");
    img.setAttribute("data-pathland-id", "1");
    const r = renderer();
    r.byId.set(1, img);
    applyBatch(
      parseBatch(buildBatch([
        [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_STRING << 16) | PROP_IMAGE_SOURCE, 0],
      ], stringEntry("javascript:alert(1)"))),
      r,
    );
    expect(img.getAttribute("src")).toBeNull();
  });

  it("rejects an unknown value type before mutating the DOM", () => {
    const span = document.createElement("span");
    span.setAttribute("data-pathland-id", "1");
    span.textContent = "keep";
    const r = renderer();
    r.byId.set(1, span);
    expect(() =>
      applyBatch(
        parseBatch(buildBatch([
          [CAT_PARAMETER, CMD_SET_TEXT, 0, 1, 0, 0],
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (0x7f << 16) | PROP_TEXT, 0],
        ], stringEntry("changed"))),
        r,
      ),
    ).toThrow(/unknown value type/);
    expect(span.textContent).toBe("keep");
  });

  it("applies SET_TEXT to a text field's input", () => {
    const tf = document.createElement("label");
    tf.className = "pathland-textfield";
    const input = document.createElement("input");
    input.type = "text";
    tf.appendChild(input);
    const r = renderer();
    r.byId.set(5, tf);
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_TEXT, 0, 5, 0, 0]], stringEntry("ab"))), r);
    expect(input.value).toBe("ab");
  });

  it("applies SELECTED to a toggle checkbox", () => {
    const toggle = document.createElement("label");
    toggle.className = "pathland-toggle";
    const box = document.createElement("input");
    box.type = "checkbox";
    toggle.appendChild(box);
    const r = renderer();
    r.byId.set(4, toggle);
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, 1, 0, 4, (0 << 16) | PROP_SELECTED, 1]])), r);
    expect(box.checked).toBe(true);
  });

  it("applies VALUE to a slider and updates the tokenized fill", () => {
    const slider = document.createElement("label");
    slider.className = "pathland-slider";
    const range = document.createElement("input");
    range.type = "range";
    range.min = "0";
    range.max = "1";
    slider.appendChild(range);
    const r = renderer();
    r.byId.set(6, slider);
    const bits = new Uint32Array(new Float32Array([0.75]).buffer)[0]!;
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, 1, 0, 6, (0 << 16) | PROP_VALUE, bits]])), r);
    expect(range.value).toBe("0.75");
    expect(range.style.getPropertyValue("--pl-slider-fill")).toBe("75%");
  });

  it("suppresses VALUE while a slider is being dragged (in-flight)", () => {
    const slider = document.createElement("label");
    slider.className = "pathland-slider";
    const range = document.createElement("input");
    range.type = "range";
    range.min = "0";
    range.max = "1";
    range.value = "0.3";
    slider.appendChild(range);
    const r = renderer();
    r.byId.set(6, slider);
    const bits = new Uint32Array(new Float32Array([0.75]).buffer)[0]!;
    const batch = () =>
      parseBatch(buildBatch([[CAT_PARAMETER, 1, 0, 6, (0 << 16) | PROP_VALUE, bits]]));

    // While the drag is in flight the server echo must not move the thumb.
    markRangeInFlight(range);
    applyBatch(batch(), r);
    expect(range.value).toBe("0.3");
    expect(range.style.getPropertyValue("--pl-slider-fill")).toBe("30%");

    // On release, inbound VALUE applies again.
    clearInFlightRange();
    applyBatch(batch(), r);
    expect(range.value).toBe("0.75");
    expect(range.style.getPropertyValue("--pl-slider-fill")).toBe("75%");
  });

  it("recomputes the slider fill when MIN_VALUE/MAX_VALUE change", () => {
    const slider = document.createElement("label");
    slider.className = "pathland-slider";
    const range = document.createElement("input");
    range.type = "range";
    range.min = "0";
    range.max = "10";
    range.value = "5";
    slider.appendChild(range);
    const r = renderer();
    r.byId.set(6, slider);

    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, 1, 0, 6, (VAL_F32 << 16) | PROP_MAX_VALUE, f32bits(20)]]),
      ),
      r,
    );
    expect(range.style.getPropertyValue("--pl-slider-fill")).toBe("25%");

    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, 1, 0, 6, (VAL_F32 << 16) | PROP_MIN_VALUE, f32bits(5)]]),
      ),
      r,
    );
    expect(range.style.getPropertyValue("--pl-slider-fill")).toBe("0%");
  });
});

describe("applyBatch · TREE", () => {
  it("builds a stack: create nodes, insert, then set text", () => {
    const r = renderer();
    const batch = parseBatch(
      buildBatch(
        [
          [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_VSTACK],
          [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
          [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
          [CAT_PARAMETER, CMD_SET_TEXT, 0, 2, 0],
        ],
        stringEntry("x"),
      ),
    );
    applyBatch(batch, r);
    const stack = r.byId.get(1) as HTMLElement;
    expect(stack).toBeInstanceOf(HTMLDivElement);
    expect(stack.style.display).toBe("flex");
    expect(stack.style.flexDirection).toBe("column");
    expect(r.byId.get(2)?.textContent).toBe("x");
    expect(stack.children).toHaveLength(1);
    expect(stack.firstElementChild?.getAttribute("data-pathland-id")).toBe("2");
  });

  it("removes a node from the DOM", () => {
    const root = document.createElement("div");
    const button = document.createElement("button");
    button.setAttribute("data-pathland-id", "9");
    root.appendChild(button);
    const r = renderer();
    r.byId.set(9, button);
    applyBatch(parseBatch(buildBatch([[CAT_TREE, 2, 0, 9, 0, 0]])), r);
    expect(root.childNodes).toHaveLength(0);
    expect(r.byId.has(9)).toBe(false);
  });

  it("inserts children at the requested index", () => {
    const r = renderer();
    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_VSTACK],
        [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_BUTTON],
        [CAT_TREE, CMD_CREATE_NODE, 0, 3, COMPONENT_TEXT],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 3],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2, 0],
      ]),
    );
    applyBatch(batch, r);
    const stack = r.byId.get(1) as HTMLElement;
    expect(stack.children[0]?.getAttribute("data-pathland-id")).toBe("2");
    expect(stack.children[1]?.getAttribute("data-pathland-id")).toBe("3");
  });

  it("moves a child to a new index", () => {
    const r = renderer();
    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_VSTACK],
        [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
        [CAT_TREE, CMD_CREATE_NODE, 0, 3, COMPONENT_TEXT],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 3],
        [CAT_TREE, CMD_MOVE_CHILD, 0, 1, 2, 1],
      ]),
    );
    applyBatch(batch, r);
    const stack = r.byId.get(1) as HTMLElement;
    expect(stack.children[0]?.getAttribute("data-pathland-id")).toBe("3");
    expect(stack.children[1]?.getAttribute("data-pathland-id")).toBe("2");
  });

  it("keeps browser focus when a batch moves the focused node", () => {
    const stack = document.createElement("div");
    stack.setAttribute("data-pathland-id", "1");
    const first = document.createElement("button");
    first.setAttribute("data-pathland-id", "2");
    const second = document.createElement("button");
    second.setAttribute("data-pathland-id", "3");
    stack.append(first, second);
    document.body.append(stack);
    const r = renderer();
    r.byId.set(1, stack);
    r.byId.set(2, first);
    r.byId.set(3, second);
    first.focus();
    expect(document.activeElement).toBe(first);

    applyBatch(
      parseBatch(buildBatch([[CAT_TREE, CMD_MOVE_CHILD, 0, 1, 3, 0]])),
      r,
    );

    expect(stack.children[0]).toBe(second);
    expect(document.activeElement).toBe(first);
  });

  it("SET_FOCUS wins over focus restoration", () => {
    const stack = document.createElement("div");
    stack.setAttribute("data-pathland-id", "1");
    const first = document.createElement("button");
    first.setAttribute("data-pathland-id", "2");
    const second = document.createElement("button");
    second.setAttribute("data-pathland-id", "3");
    stack.append(first, second);
    document.body.append(stack);
    const r = renderer();
    r.byId.set(1, stack);
    r.byId.set(2, first);
    r.byId.set(3, second);
    first.focus();

    applyBatch(
      parseBatch(buildBatch([
        [CAT_TREE, CMD_MOVE_CHILD, 0, 1, 2, 1],
        [CAT_META, CMD_SET_FOCUS, 0, 3, 1],
      ])),
      r,
    );

    expect(document.activeElement).toBe(second);
  });

  it("SET_FOCUS avoids native focus centering and reveals minimally", () => {
    const button = document.createElement("button");
    button.setAttribute("data-pathland-id", "1");
    document.body.append(button);
    const focus = vi.fn();
    button.focus = focus;
    const reveal = vi.fn();
    button.scrollIntoView = reveal;
    const r = renderer();
    r.byId.set(1, button);

    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_SET_FOCUS, 0, 1, 1]])), r);

    expect(focus).toHaveBeenCalledWith({ preventScroll: true });
    expect(reveal).toHaveBeenCalledWith({
      block: "nearest",
      inline: "nearest",
      behavior: expect.stringMatching(/^(auto|smooth)$/),
    });
  });
});

describe("setNodeText", () => {
  it("writes through to the composite's label span", () => {
    const slider = document.createElement("label");
    slider.className = "pathland-slider";
    const input = document.createElement("input");
    input.type = "range";
    const span = document.createElement("span");
    span.className = "pathland-text";
    slider.append(input, span);
    setNodeText(slider, "50%");
    expect(span.textContent).toBe("50%");
  });
});

describe("applyBatch · META + design tokens + string props", () => {
  it("META::RESET clears the DOM and the registry", () => {
    const root = document.createElement("div");
    const span = document.createElement("span");
    span.setAttribute("data-pathland-id", "1");
    root.appendChild(span);
    const r = renderer();
    r.byId.set(1, span);
    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_RESET, 0, 0, 0, 0]])), r);
    expect(root.childNodes).toHaveLength(0);
    expect(r.byId.size).toBe(0);
  });

  it("SET_DESIGN_TOKEN applies a CSS variable via the default token sink", () => {
    // A = token-path string offset (0), B low byte = valueType COLOR (0x07), C = 0xAARRGGBB.
    const batch = parseBatch(
      buildBatch([[CAT_PARAMETER, CMD_SET_DESIGN_TOKEN, 0, 0, 0x07, 0xff0000ff]], stringEntry("color.primary")),
    );
    applyBatch(batch, renderer());
    const style = document.head.querySelector("style[data-pathland-tokens]");
    expect(style?.textContent).toContain(":root{--pl-color-primary:rgba(0,0,255,1.000);}");
  });

  it("SET_DESIGN_TOKEN scopes a dark.* override inside the dark media query", () => {
    const batch = parseBatch(
      buildBatch([[CAT_PARAMETER, CMD_SET_DESIGN_TOKEN, 0, 0, 0x07, 0xff60a5fa]], stringEntry("dark.color.primary")),
    );
    applyBatch(batch, renderer());
    const style = document.head.querySelector("style[data-pathland-tokens]");
    expect(style?.textContent).toContain(
      "@media (prefers-color-scheme: dark){:root:not([data-pathland-scheme]){--pl-color-primary:rgba(96,165,250,1.000);}}",
    );
  });

  it("SET_DESIGN_TOKEN registers a length token with px", () => {
    const batch = parseBatch(
      buildBatch([[CAT_PARAMETER, CMD_SET_DESIGN_TOKEN, 0, 0, 0x04, 0x40800000]], stringEntry("space.base")),
    );
    applyBatch(batch, renderer());
    const style = document.head.querySelector("style[data-pathland-tokens]");
    expect(style?.textContent).toContain(":root{--pl-space-base:4px;}");
  });

  it("SET_DESIGN_TOKEN resolves a STRING-valued override (font.body.family)", () => {
    // Path "font.body.family" (16 chars → entry 20 B) at offset 0, value
    // "Inter" at offset 20 — the conformance vector 20 wire shape.
    const path = stringEntry("font.body.family");
    const value = stringEntry("Inter");
    const strings = new Uint8Array(path.length + value.length);
    strings.set(path, 0);
    strings.set(value, path.length);
    const batch = parseBatch(
      buildBatch([[CAT_PARAMETER, CMD_SET_DESIGN_TOKEN, 0, 0, VAL_STRING, 20]], strings),
    );
    applyBatch(batch, renderer());
    const style = document.head.querySelector("style[data-pathland-tokens]");
    expect(style?.textContent).toContain(":root{--pl-font-body-family:'Inter';}");
  });

  it("META SET_FOCUS A=0 clears the active focus target", () => {
    const target = document.createElement("div");
    target.setAttribute("tabindex", "0");
    document.body.append(target);
    const r = renderer();
    r.byId.set(32, target);

    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_SET_FOCUS, 0, 32, 1, 0]])), r);
    expect(document.activeElement).toBe(target);

    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_SET_FOCUS, 0, 0, 0, 0]])), r);
    expect(document.activeElement).not.toBe(target);
    target.remove();
  });

  it("applies SET_FOCUS after the target is created in the same batch", () => {
    const parent = document.createElement("div");
    parent.setAttribute("data-pathland-id", "32");
    document.body.append(parent);
    const r = renderer();
    r.byId.set(32, parent);
    applyBatch(
      parseBatch(
        buildBatch([
          [CAT_TREE, CMD_CREATE_NODE, 0, 33, COMPONENT_BUTTON],
          [CAT_TREE, CMD_INSERT_CHILD, 0, 32, 33, 0],
          [CAT_META, CMD_SET_FOCUS, 0, 33, 1, 0],
        ]),
      ),
      r,
    );
    expect(document.activeElement).toBe(r.byId.get(33));
    parent.remove();
  });

  it("META SET_FOCUS focuses the target element", () => {
    const target = document.createElement("div");
    target.setAttribute("tabindex", "0");
    document.body.append(target);
    const r = renderer();
    r.byId.set(31, target);

    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_SET_FOCUS, 0, 31, 1, 0]])), r);
    expect(document.activeElement).toBe(target);

    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_SET_FOCUS, 0, 31, 0, 0]])), r);
    expect(document.activeElement).not.toBe(target);
    target.remove();
  });

  it("META::SET_COLOR_SCHEME sets/removes the document scheme attribute", () => {
    const r = renderer();

    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_SET_COLOR_SCHEME, 0, 2, 0, 0]])), r);
    expect(document.documentElement.dataset.pathlandScheme).toBe("dark");
    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_SET_COLOR_SCHEME, 0, 1, 0, 0]])), r);
    expect(document.documentElement.dataset.pathlandScheme).toBe("light");
    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_SET_COLOR_SCHEME, 0, 0, 0, 0]])), r);
    expect(document.documentElement.dataset.pathlandScheme).toBeUndefined();
  });

  it("META::SET_WINDOW_METADATA updates title, description, lang and clears", () => {
    const r: DomRenderer = { byId: new Map<number, Node>(), defaultTitle: "Default" };
    const metaOp = (field: number, text: string) =>
      parseBatch(buildBatch([[CAT_META, CMD_SET_WINDOW_METADATA, 0, field, 0, 0]], stringEntry(text)));

    applyBatch(metaOp(WINDOW_TITLE, "Library"), r);
    expect(document.title).toBe("Library");

    applyBatch(metaOp(WINDOW_DESCRIPTION, "8 songs"), r);
    expect(document.head.querySelector('meta[name="description"]')?.getAttribute("content")).toBe("8 songs");

    applyBatch(metaOp(WINDOW_LOCALE, "da"), r);
    expect(document.documentElement.lang).toBe("da");

    // Empty clears the field → renderer defaults.
    applyBatch(metaOp(WINDOW_TITLE, ""), r);
    expect(document.title).toBe("Default");
    applyBatch(metaOp(WINDOW_DESCRIPTION, ""), r);
    expect(document.head.querySelector('meta[name="description"]')).toBeNull();
    applyBatch(metaOp(WINDOW_LOCALE, ""), r);
    expect(document.documentElement.hasAttribute("lang")).toBe(false);
  });

  it("META::RESET_THEME clears the managed token overrides", () => {
    const r = renderer();
    applyBatch(
      parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_DESIGN_TOKEN, 0, 0, 0x07, 0xff0000ff]], stringEntry("color.primary"))),
      r,
    );
    expect(document.head.querySelector("style[data-pathland-tokens]")?.textContent).toContain("--pl-color-primary");
    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_RESET_THEME, 0, 0, 0, 0]])), r);
    expect(document.head.querySelector("style[data-pathland-tokens]")?.textContent).toBe("");
  });

  it("resolves a DESIGN_TOKEN property reference to var()", () => {
    const span = document.createElement("span");
    const r = renderer();
    r.byId.set(11, span);
    const batch = parseBatch(
      buildBatch(
        [[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 11, (VAL_DESIGN_TOKEN << 16) | PROP_COLOR, 0]],
        stringEntry("color.primary"),
      ),
    );
    applyBatch(batch, r);
    expect(span.getAttribute("style")).toContain("color:var(--pl-color-primary, unset)");
  });

  it("resolves a generative space.<N> property reference to calc()", () => {
    const vstack = document.createElement("div");
    const r = renderer();
    r.byId.set(12, vstack);
    const batch = parseBatch(
      buildBatch(
        [[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 12, (VAL_DESIGN_TOKEN << 16) | PROP_SPACING, 0]],
        stringEntry("space.2"),
      ),
    );
    applyBatch(batch, r);
    expect(vstack.style.gap).toBe("calc(var(--pl-space-base) * 2)");
  });

  it("applies IMAGE_SOURCE to an img", () => {
    const img = document.createElement("img");
    const r = renderer();
    r.byId.set(8, img);
    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 8, (VAL_STRING << 16) | PROP_IMAGE_SOURCE, 0]], stringEntry("/logo.png")),
      ),
      r,
    );
    expect(img.getAttribute("src")).toBe("/logo.png");
  });

  it("applies the TEXT property like SET_TEXT", () => {
    const span = document.createElement("span");
    const r = renderer();
    r.byId.set(9, span);
    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 9, (VAL_STRING << 16) | PROP_TEXT, 0]], stringEntry("hello")),
      ),
      r,
    );
    expect(span.textContent).toBe("hello");
  });

  it("applying a LABEL to a composite never wipes its children", () => {
    // A button whose label is a composite (icon + text): re-applying its accessibility
    // LABEL on a resync must not clobber the children (SSR renders no visible label on
    // composites — the accessible name stays on the control).
    const button = document.createElement("button");
    const img = document.createElement("img");
    const span = document.createElement("span");
    span.textContent = "Home";
    button.append(img, span);
    const r = renderer();
    r.byId.set(4, button);
    r.byId.set(5, img);
    r.byId.set(6, span);

    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 4, (VAL_STRING << 16) | PROP_LABEL, 0]], stringEntry("Home")),
      ),
      r,
    );
    expect(button.childNodes.length).toBe(2);
    expect(button.firstChild).toBe(img);
    expect(button.lastChild).toBe(span);
    expect(button.textContent).toBe("Home");
    expect(button.getAttribute("aria-label")).toBe("Home");
  });

  it("a LABEL emitted before a composite's children is not rendered as text", () => {
    // Fresh nodes (e.g. a ViewThatFits candidate swap) emit CREATE + properties
    // BEFORE the children. The label must stay an accessible name, not become a
    // text node that precedes the later-inserted icon.
    const r = renderer();
    applyBatch(
      parseBatch(
        buildBatch(
          [
            [CAT_TREE, CMD_CREATE_NODE, 0, 4, COMPONENT_BUTTON, 0],
            [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 4, (VAL_STRING << 16) | PROP_LABEL, 0],
            [CAT_TREE, CMD_CREATE_NODE, 0, 5, COMPONENT_ICON, 0],
            [CAT_TREE, CMD_INSERT_CHILD, 0, 4, 5, 0],
          ],
          stringEntry("Play"),
        ),
      ),
      r,
    );
    const button = r.byId.get(4) as HTMLButtonElement;
    const icon = r.byId.get(5) as SVGElement;
    expect(button.childNodes.length).toBe(1);
    expect(button.firstChild).toBe(icon);
    expect(button.textContent).toBe("");
    expect(button.getAttribute("aria-label")).toBe("Play");
    expect(icon.getAttribute("aria-hidden")).toBe("true");
    expect(icon.getAttribute("aria-label")).toBeNull();
  });

  it("a LABEL update keeps the accessible name on the control, not its icon", () => {
    const button = document.createElement("button");
    const icon = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    icon.setAttribute("class", "pathland-icon");
    icon.setAttribute("aria-hidden", "true");
    button.appendChild(icon);
    const r = renderer();
    r.byId.set(4, button);
    r.byId.set(5, icon);

    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 4, (VAL_STRING << 16) | PROP_LABEL, 0]], stringEntry("Pause")),
      ),
      r,
    );
    expect(button.getAttribute("aria-label")).toBe("Pause");
    expect(button.textContent).toBe("");
    expect(icon.getAttribute("aria-label")).toBeNull();
    expect(icon.getAttribute("aria-hidden")).toBe("true");
  });

  it("a LABEL names a slider's inner input", () => {
    const label = document.createElement("label");
    label.className = "pathland-slider";
    const input = document.createElement("input");
    input.type = "range";
    label.appendChild(input);
    const r = renderer();
    r.byId.set(3, label);
    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 3, (VAL_STRING << 16) | PROP_LABEL, 0]], stringEntry("Volume")),
      ),
      r,
    );
    expect(input.getAttribute("aria-label")).toBe("Volume");
  });

  it("a positive LINE_LIMIT clamps the text via the webkit box model", () => {
    const span = document.createElement("span");
    const r = renderer();
    r.byId.set(11, span);
    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 11, (VAL_U32 << 16) | PROP_LINE_LIMIT, 1]]),
      ),
      r,
    );
    expect(span.style.webkitLineClamp).toBe("1");
    expect(span.style.getPropertyValue("-webkit-box-orient")).toBe("vertical");
    expect(span.style.getPropertyValue("box-orient")).toBe("");
    // `display:-webkit-box` is also set (real browsers reflect it); happy-dom's CSSOM
    // drops the vendor value, so it can't be asserted here.
  });

  it("SET_DATE on a time input writes millis-of-day as HH:MM", () => {
    const input = document.createElement("input");
    input.type = "time";
    const r = renderer();
    r.byId.set(10, input);
    applyBatch(parseBatch(buildBatch([[CAT_PARAMETER, CMD_SET_DATE, 0, 10, 0, 3600000]])), r);
    expect(input.value).toBe("01:00");
  });
});

describe("applyBatch · hydration reconciliation (no-replay-on-connect)", () => {
  it("reconciles a full snapshot against the SSR-hydrated DOM without clobbering or duplicating", () => {
    // Simulate SSR: a visible stack with a text child, hydrated into byId.
    const root = document.createElement("div");
    const stack = document.createElement("div");
    stack.setAttribute("data-pathland-id", "1");
    const span = document.createElement("span");
    span.setAttribute("data-pathland-id", "2");
    stack.appendChild(span);
    root.appendChild(stack);
    document.body.appendChild(root);

    const r = renderer();
    r.byId.set(1, stack);
    r.byId.set(2, span);

    // The full mount frame the server used to replay over WS (TREE + STYLE).
    const batch = parseBatch(
      buildBatch(
        [
          [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_VSTACK],
          [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
          [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
          [CAT_PARAMETER, CMD_SET_TEXT, 0, 2, 0],
        ],
        stringEntry("Hello"),
      ),
    );
    applyBatch(batch, r);

    // No duplicates: the hydrated stack still has exactly one element child.
    expect(stack.children).toHaveLength(1);
    // The visible hydrated element (not a detached clone) got the text.
    expect(span.textContent).toBe("Hello");
    // byId still points at the visible elements.
    expect(r.byId.get(1)).toBe(stack);
    expect(r.byId.get(2)).toBe(span);

    document.body.removeChild(root);
  });

  it("still inserts genuinely new runtime children", () => {
    const stack = document.createElement("div");
    stack.setAttribute("data-pathland-id", "1");
    document.body.appendChild(stack);
    const r = renderer();
    r.byId.set(1, stack);

    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 7, COMPONENT_BUTTON],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 7],
      ]),
    );
    applyBatch(batch, r);
    expect(stack.children).toHaveLength(1);
    expect(r.byId.get(7)?.textContent).toBe("");
    document.body.removeChild(stack);
  });
});

describe("applyBatch · navigation (spec DSL.md §4.5)", () => {
  it("mirrors a ROUTE change into the slot attribute and the onRoute hook", () => {
    const slot = document.createElement("div");
    slot.setAttribute("data-pathland-id", "1");
    const routes: string[] = [];
    const r = renderer();
    r.onRoute = (path) => routes.push(path);
    r.byId.set(1, slot);

    const batch = parseBatch(
      buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_STRING << 16) | PROP_ROUTE, 0]], stringEntry("/users/7")),
    );
    applyBatch(batch, r);
    expect(slot.getAttribute("data-pathland-route")).toBe("/users/7");
    expect(routes).toEqual(["/users/7"]);
  });

  it("animates a child inserted into a transition-hinted slot", () => {
    const r = renderer();
    const slot = document.createElement("div");
    slot.setAttribute("data-pathland-id", "1");
    slot.setAttribute("data-pathland-transition", "fade");
    r.byId.set(1, slot);

    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
      ]),
    );
    applyBatch(batch, r);
    const child = r.byId.get(2) as HTMLElement;
    expect(child.style.animation).toContain("pl-fade");
    expect(document.head.querySelector("style[data-pathland-transitions]")).not.toBeNull();
  });

  it("does not animate children of a slot without a transition hint", () => {
    const r = renderer();
    const stack = document.createElement("div");
    stack.setAttribute("data-pathland-id", "1");
    r.byId.set(1, stack);

    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
      ]),
    );
    applyBatch(batch, r);
    expect((r.byId.get(2) as HTMLElement).style.animation).toBe("");
  });

  it("draws a default back button on a PlatformDefault slot at depth > 1", () => {
    const r = renderer();
    const backs: string[] = [];
    r.onNavigateBack = () => backs.push("back");
    const slot = document.createElement("div");
    slot.setAttribute("data-pathland-id", "1");
    slot.setAttribute("data-pathland-route", "/users");
    r.byId.set(1, slot);

    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
        [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_U32 << 16) | PROP_NAV_DEPTH, 2],
      ]),
    );
    applyBatch(batch, r);

    const back = slot.querySelector(".pathland-nav-back");
    expect(back).not.toBeNull();
    // The injected button is excluded from reconcile indexing: a child inserted
    // after it still lands in the right slot position.
    expect(slot.children[0]).toBe(back);
    expect(slot.children[1]).toBe(r.byId.get(2));

    (back as HTMLButtonElement).click();
    expect(backs).toEqual(["back"]);
  });

  it("removes the default back button when depth returns to 1", () => {
    const r = renderer();
    const slot = document.createElement("div");
    slot.setAttribute("data-pathland-id", "1");
    slot.setAttribute("data-pathland-route", "/");
    r.byId.set(1, slot);

    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_U32 << 16) | PROP_NAV_DEPTH, 2]]),
      ),
      r,
    );
    expect(slot.querySelector(".pathland-nav-back")).not.toBeNull();

    applyBatch(
      parseBatch(
        buildBatch([[CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_U32 << 16) | PROP_NAV_DEPTH, 1]]),
      ),
      r,
    );
    expect(slot.querySelector(".pathland-nav-back")).toBeNull();
  });

  it("never draws a back button on a Custom-chrome slot", () => {
    const r = renderer();
    const slot = document.createElement("div");
    slot.setAttribute("data-pathland-id", "1");
    slot.setAttribute("data-pathland-route", "/users");
    r.byId.set(1, slot);

    applyBatch(
      parseBatch(
        buildBatch([
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_NAV_CHROME, f32bits(1)],
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_U32 << 16) | PROP_NAV_DEPTH, 3],
        ]),
      ),
      r,
    );
    expect(slot.querySelector(".pathland-nav-back")).toBeNull();
    expect(slot.getAttribute("data-pathland-nav-chrome")).toBe("custom");
  });

  it("hydrates a default back button from the SSR HTML (data-pathland-depth)", () => {
    const r = renderer();
    const slot = document.createElement("div");
    slot.setAttribute("data-pathland-id", "1");
    slot.setAttribute("data-pathland-route", "/users");
    slot.setAttribute("data-pathland-depth", "2");
    r.byId.set(1, slot);

    updateNavBackButtons(r);
    expect(slot.querySelector(".pathland-nav-back")).not.toBeNull();
  });

  it("wraps children inserted into a ZStack in a grid-area cell shell (runtime overlap)", () => {
    const r = renderer();
    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_ZSTACK],
        [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
        [CAT_TREE, CMD_CREATE_NODE, 0, 3, COMPONENT_BUTTON],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 3],
      ]),
    );
    applyBatch(batch, r);
    const zstack = r.byId.get(1) as HTMLElement;
    const first = r.byId.get(2) as HTMLElement;
    const second = r.byId.get(3) as HTMLElement;
    // Mirrors the Rust SSR renderer's per-child
    // `<div style="grid-area:1/1;justify-self:...;align-self:...">` shell
    // (overlap in the ZSTACK grid's single cell). The shell has no explicit
    // width/height: a FILL child stretches to the track (align-self:stretch),
    // a Hug child keeps its content size and is positioned per ALIGNMENT.
    const wrappers = Array.from(zstack.children).filter((el) => el instanceof HTMLElement);
    expect(wrappers).toHaveLength(2);
    for (const wrapper of wrappers) {
      const el = wrapper as HTMLElement;
      expect(el.style.gridArea).toBe("1/1");
      expect(el.style.width).toBe("");
      expect(el.style.height).toBe("");
      expect(el.tagName).toBe("DIV");
    }
    expect(zstack.contains(first)).toBe(true);
    expect(zstack.contains(second)).toBe(true);
    expect(first.parentElement).not.toBe(zstack);
    // Tracks are minmax(0,1fr): a bare 1fr track's auto minimum is the largest
    // child's min-content size, which would overflow a short viewport and push
    // an end-aligned child (a player bar) out of view.
    expect(zstack.style.gridTemplateColumns).toBe("minmax(0,1fr)");
    expect(zstack.style.gridTemplateRows).toBe("minmax(0,1fr)");
  });

  it("splits a ZStack 2D ALIGNMENT into justify-self/align-self (topTrailing)", () => {
    const r = renderer();
    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_ZSTACK],
        [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_ALIGNMENT, f32bits(ALIGN_TOP_TRAILING)],
        [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
      ]),
    );
    applyBatch(batch, r);
    const zstack = r.byId.get(1) as HTMLElement;
    expect(zstack.style.justifyItems).toBe("end"); // horizontal end
    expect(zstack.style.alignItems).toBe("start"); // vertical start
    const shell = zstack.children[0] as HTMLElement;
    expect(shell.style.justifySelf).toBe("end");
    expect(shell.style.alignSelf).toBe("start");
  });

  it("applies a ZStack child's Z_INDEX to its wrapper shell (draw-order override)", () => {
    const r = renderer();
    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_ZSTACK],
        [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
        [CAT_TREE, CMD_CREATE_NODE, 0, 3, COMPONENT_TEXT],
        // The FIRST child has z-index 5 (F32 — the DSL wire type): its shell
        // must carry it so it draws above the later sibling.
        [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 2, (VAL_F32 << 16) | PROP_Z_INDEX, f32bits(5)],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 3],
      ]),
    );
    applyBatch(batch, r);
    const zstack = r.byId.get(1) as HTMLElement;
    expect(zstack.style.isolation).toBe("isolate"); // scopes shell z-indexes
    const child = r.byId.get(2) as HTMLElement;
    const shell = child.parentElement as HTMLElement;
    expect(shell.parentElement).toBe(zstack); // it is the ZSTACK's grid shell
    expect(shell.style.zIndex).toBe("5");
    expect(child.style.zIndex).toBe("5");
    const sibling = r.byId.get(3) as HTMLElement;
    expect((sibling.parentElement as HTMLElement).style.zIndex).toBe("0");
  });

  it("mirrors GRID_COLUMNS/GRID_ROWS into track templates (never pixel sizes) and wraps cells", () => {
    const r = renderer();
    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_GRID],
        [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_GRID_COLUMNS, f32bits(2)],
        [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_GRID_ROWS, f32bits(3)],
        [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
        [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2],
      ]),
    );
    applyBatch(batch, r);
    const grid = r.byId.get(1) as HTMLElement;
    expect(grid.style.gridTemplateColumns).toBe("repeat(2,minmax(0,1fr))");
    expect(grid.style.gridTemplateRows).toBe("repeat(3,minmax(0,1fr))");
    expect(grid.style.width).not.toBe("2px"); // a count, never a pixel box
    expect(grid.style.height).not.toBe("3px");
    expect(grid.style.justifyItems).toBe("start");
    expect(grid.style.alignItems).toBe("start");
    // A Hug cell is wrapped in an auto-placed shell positioned at start.
    const cell = r.byId.get(2) as HTMLElement;
    const wrapper = cell.parentElement as HTMLElement;
    expect(wrapper.tagName).toBe("DIV");
    expect(wrapper.style.justifySelf).toBe("start");
    expect(wrapper.style.alignSelf).toBe("start");
  });

  it("LAZY_HGRID reads GRID_ROWS (the fixed track) and ignores GRID_COLUMNS", () => {
    const r = renderer();
    const batch = parseBatch(
      buildBatch([
        [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_LAZY_HGRID],
        [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_GRID_COLUMNS, f32bits(2)],
        [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_GRID_ROWS, f32bits(3)],
      ]),
    );
    applyBatch(batch, r);
    const grid = r.byId.get(1) as HTMLElement;
    expect(grid.style.gridTemplateRows).toBe("repeat(3,minmax(0,1fr))");
    expect(grid.style.gridTemplateColumns).toBe("");
    expect(grid.style.gridAutoFlow).toBe("column");
    expect(grid.style.gridAutoColumns).toBe("minmax(0,1fr)");
  });

  it("morphs a ProgressView between spinner and determinate progress", () => {
    const r = renderer();
    applyBatch(
      parseBatch(
        buildBatch([
          [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_PROGRESS_VIEW],
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_U8 << 16) | PROP_IS_INDETERMINATE, 1],
        ]),
      ),
      r,
    );
    const spinner = r.byId.get(1) as HTMLElement;
    expect(spinner.classList.contains("pathland-spinner")).toBe(true);
    expect(spinner.tagName).toBe("DIV");

    applyBatch(
      parseBatch(
        buildBatch([
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_PROGRESS, f32bits(0.5)],
        ]),
      ),
      r,
    );
    const progress = r.byId.get(1);
    expect(progress).toBeInstanceOf(HTMLProgressElement);
    expect((progress as HTMLProgressElement).value).toBeCloseTo(0.5);
    expect((progress as HTMLProgressElement).max).toBe(1);
  });
});

describe("applyBatch · semantic roles (generated role-spec)", () => {
  const roleBatch = (id: number, component: number, role: number) =>
    buildBatch([
      [CAT_TREE, CMD_CREATE_NODE, 0, id, component],
      [CAT_PARAMETER, CMD_SET_PROPERTY, 0, id, (VAL_F32 << 16) | PROP_ROLE, f32bits(role)],
    ]);

  const styleBatch = (id: number, component: number, style: number) =>
    buildBatch([
      [CAT_TREE, CMD_CREATE_NODE, 0, id, component],
      [CAT_PARAMETER, CMD_SET_PROPERTY, 0, id, (VAL_F32 << 16) | PROP_TEXT_STYLE, f32bits(style)],
    ]);

  it("retags a generic Text with role=HEADER to an <h2> (no redundant role attr)", () => {
    const r = renderer();
    applyBatch(parseBatch(roleBatch(1, COMPONENT_TEXT, ROLE_HEADER)), r);
    const el = r.byId.get(1) as HTMLElement;
    expect(el.tagName.toLowerCase()).toBe("h2");
    expect(el.getAttribute("role")).toBeNull();
  });

  it("retags a generic stack with role=BANNER to a <header>", () => {
    const r = renderer();
    applyBatch(parseBatch(roleBatch(1, COMPONENT_VSTACK, ROLE_BANNER)), r);
    const el = r.byId.get(1) as HTMLElement;
    expect(el.tagName.toLowerCase()).toBe("header");
    expect(el.getAttribute("role")).toBeNull();
  });

  it("a heading TEXT_STYLE makes a Text a heading even without a role (TITLE2 -> <h3>)", () => {
    const r = renderer();
    applyBatch(parseBatch(styleBatch(1, COMPONENT_TEXT, TEXT_STYLE_TITLE2)), r);
    const el = r.byId.get(1) as HTMLElement;
    expect(el.tagName.toLowerCase()).toBe("h3");
    expect(el.getAttribute("role")).toBeNull();
  });

  it("a non-heading TEXT_STYLE (SUBHEADLINE) stays a <span>", () => {
    const r = renderer();
    applyBatch(parseBatch(styleBatch(1, COMPONENT_TEXT, TEXT_STYLE_SUBHEADLINE)), r);
    const el = r.byId.get(1) as HTMLElement;
    expect(el.tagName.toLowerCase()).toBe("span");
  });

  it("a heading TEXT_STYLE wins over the role default (LARGE_TITLE + HEADER -> <h1>)", () => {
    const r = renderer();
    applyBatch(
      parseBatch(
        buildBatch([
          [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_TEXT],
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_TEXT_STYLE, f32bits(TEXT_STYLE_LARGE_TITLE)],
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_ROLE, f32bits(ROLE_HEADER)],
        ]),
      ),
      r,
    );
    const el = r.byId.get(1) as HTMLElement;
    expect(el.tagName.toLowerCase()).toBe("h1");
  });

  it("a TEXT_STYLE applies the renderer's default size and weight", () => {
    const r = renderer();
    applyBatch(parseBatch(styleBatch(1, COMPONENT_TEXT, TEXT_STYLE_TITLE2)), r);
    const el = r.byId.get(1) as HTMLElement;
    expect(el.style.fontSize).toBe("22px");
    expect(el.style.fontWeight).toBe("700");
  });

  it("an explicit FONT_SIZE wins over a TEXT_STYLE even when the style arrives last", () => {
    const r = renderer();
    applyBatch(
      parseBatch(
        buildBatch([
          [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_TEXT],
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_FONT_SIZE, f32bits(11)],
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_TEXT_STYLE, f32bits(TEXT_STYLE_LARGE_TITLE)],
        ]),
      ),
      r,
    );
    const el = r.byId.get(1) as HTMLElement;
    expect(el.style.fontSize).toBe("11px");
    // The non-overridden axis still comes from the style (LARGE_TITLE is bold).
    expect(el.style.fontWeight).toBe("700");
  });

  it("an explicit FONT_WEIGHT wins over a TEXT_STYLE", () => {
    const r = renderer();
    applyBatch(
      parseBatch(
        buildBatch([
          [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_TEXT],
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_FONT_WEIGHT, f32bits(400)],
          [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_F32 << 16) | PROP_TEXT_STYLE, f32bits(TEXT_STYLE_LARGE_TITLE)],
        ]),
      ),
      r,
    );
    const el = r.byId.get(1) as HTMLElement;
    expect(el.style.fontWeight).toBe("400");
    expect(el.style.fontSize).toBe("34px");
  });

  it("a control component keeps its native element and no role attribute", () => {
    const r = renderer();
    applyBatch(parseBatch(roleBatch(1, COMPONENT_BUTTON, ROLE_HEADER)), r);
    const el = r.byId.get(1) as HTMLElement;
    expect(el.tagName.toLowerCase()).toBe("button");
    expect(el.getAttribute("role")).toBeNull();
  });

  it("a reserved/unknown role code is a no-op on a generic shell", () => {
    const r = renderer();
    applyBatch(parseBatch(roleBatch(1, COMPONENT_TEXT, 14)), r); // reserved (was a control role)
    const el = r.byId.get(1) as HTMLElement;
    expect(el.tagName.toLowerCase()).toBe("span");
    expect(el.getAttribute("role")).toBeNull();
  });

  it("a MENU renders with its intrinsic role=\"menu\"", () => {
    const r = renderer();
    applyBatch(
      parseBatch(
        buildBatch([[CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_MENU]]),
      ),
      r,
    );
    const el = r.byId.get(1) as HTMLElement;
    expect(el.getAttribute("role")).toBe("menu");
  });

  it("a semantic icon renders a filled Remix svg from its canonical name", () => {
    noNetworkIcons();
    // The SSR page embeds the glyph (the DOM-seed the lazy resolver reads) —
    // here "play" already appears in the document, so the swap is synchronous.
    seedGlyph("play", '<path d="M19.376 12.4161L8.77735 19.4818"/>');

    const r = renderer();
    applyBatch(
      parseBatch(
        buildBatch(
          [
            [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_ICON],
            [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_STRING << 16) | PROP_ICON_NAME, 0],
          ],
          stringEntry("play"),
        ),
      ),
      r,
    );
    const el = r.byId.get(1) as HTMLElement;
    expect(el.tagName.toLowerCase()).toBe("svg");
    expect(el.getAttribute("class")).toContain("pathland-icon");
    expect(el.getAttribute("fill")).toBe("currentColor");
    expect(el.getAttribute("aria-hidden")).toBe("true");
    expect(el.getAttribute("data-pathland-icon")).toBe("play");
    // The Remix play glyph is a single filled path (no stroke), from the embedded copy.
    expect(el.innerHTML).toContain('d="M19.376 12.4161L8.77735 19.4818');
    expect(el.innerHTML).not.toContain("stroke=");
  });

  it("an unknown icon name and a LABEL adjust the icon's aria", () => {
    noNetworkIcons();
    const r = renderer();
    applyBatch(
      parseBatch(
        buildBatch(
          [
            [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_ICON],
            [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_STRING << 16) | PROP_ICON_NAME, 0],
            [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_STRING << 16) | PROP_LABEL, 16],
          ],
          new Uint8Array([...stringEntry("no-such-icon"), ...stringEntry("Playlist")]),
        ),
      ),
      r,
    );
    const el = r.byId.get(1) as HTMLElement;
    expect(el.innerHTML).toContain("circ"); // fallback glyph (no embedded copy, no glyph served)
    expect(el.getAttribute("role")).toBe("img");
    expect(el.getAttribute("aria-label")).toBe("Playlist");
    expect(el.getAttribute("aria-hidden")).toBeNull();
  });

  it("an ICON_NAME delta swaps a hydrated play button to pause (lazy fetch)", async () => {
    // The live play/pause toggle: the SSR svg advertises "play" with the play
    // glyph inline, then a WS delta sets ICON_NAME=pause. The glyph must not be
    // pasted from the element itself (the play<->pause self-match regression).
    const PAUSE = '<path d="M6 5H8V19H6V5ZM16 5H18V19H16V5Z"/>';
    vi.stubGlobal("fetch", async () => ({
      ok: true,
      text: async () => '<svg viewBox="0 0 24 24" fill="currentColor">' + PAUSE + "</svg>",
    }));

    const el = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    el.setAttribute("data-pathland-id", "1");
    el.setAttribute("class", "pathland-icon");
    el.setAttribute("data-pathland-icon", "play");
    el.innerHTML = '<path d="M19.376 12.4161L8.77735 19.4818"/>';
    document.body.appendChild(el);
    const r = renderer();
    r.byId.set(1, el);

    applyBatch(
      parseBatch(
        buildBatch(
          [
            [CAT_PARAMETER, CMD_SET_PROPERTY, 0, 1, (VAL_STRING << 16) | PROP_ICON_NAME, 0],
          ],
          stringEntry("pause"),
        ),
      ),
      r,
    );

    expect(el.getAttribute("data-pathland-icon")).toBe("pause");
    // Did NOT paste the element's own play glyph back (it shows the fallback
    // synchronously, then the fetched pause glyph).
    expect(el.innerHTML).not.toContain('d="M19.376');
    await vi.waitFor(() => expect(el.innerHTML).toContain('d="M6 5H8V19H6V5'), { timeout: 2000 });
  });
});
describe("lazy visible-range reporting", () => {
  it("forces a final report even when the visible range is unchanged", () => {
    document.body.innerHTML =
      '<div data-pathland-id="1" data-pathland-lazy="vertical" ' +
      'data-pathland-item-count="100" data-pathland-item-extent="44px" ' +
      'data-event-listeners="1024" data-pathland-first-item-index="0"></div>';
    const r = renderer();
    let calls = 0;
    r.onVisibleRangeEvent = () => {
      calls++;
    };

    refreshLazyWindows(r);
    expect(calls).toBe(1);
    // A repeat report with the same range is coalesced.
    refreshLazyWindows(r);
    expect(calls).toBe(1);
    // The end-of-scroll report bypasses the coalescing so the engine can
    // release prefetched rows.
    refreshLazyWindows(r, true);
    expect(calls).toBe(2);
  });

  it("reports the settled range after a fast back-and-forth scroll", () => {
    document.body.innerHTML = "";
    const scroller = document.createElement("div");
    scroller.style.overflowY = "auto";
    const lazy = document.createElement("div");
    lazy.setAttribute("data-pathland-id", "1");
    lazy.setAttribute("data-pathland-lazy", "vertical");
    lazy.setAttribute("data-pathland-item-count", "1000");
    lazy.setAttribute("data-pathland-item-extent", "20px");
    lazy.setAttribute("data-pathland-item-spacing", "0px");
    lazy.setAttribute("data-pathland-first-item-index", "0");
    lazy.setAttribute("data-event-listeners", "1024");
    scroller.appendChild(lazy);
    document.body.appendChild(scroller);

    let scrollTop = 0;
    Object.defineProperty(scroller, "scrollTop", {
      configurable: true,
      get: () => scrollTop,
      set: (value: number) => {
        scrollTop = value;
      },
    });
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 200 });
    scroller.getBoundingClientRect = () =>
      ({ top: 0, left: 0, right: 200, bottom: 200, width: 200, height: 200, x: 0, y: 0 }) as DOMRect;
    lazy.getBoundingClientRect = () =>
      ({ top: -scrollTop, left: 0, right: 200, bottom: -scrollTop + 200, width: 200, height: 200, x: 0, y: -scrollTop }) as DOMRect;

    const r = renderer();
    const ranges: Array<{ first: number; count: number }> = [];
    r.onVisibleRangeEvent = (batch) => {
      const op = parseBatch(batch).opcodes[0]!;
      expect(op.command).toBe(CMD_VISIBLE_RANGE);
      ranges.push({ first: op.b, count: op.c });
    };

    for (const top of [100, 10000, 500, 18000, 1000]) {
      scroller.scrollTop = top;
      refreshLazyWindows(r);
    }

    expect(ranges.at(-1)).toEqual({ first: 50, count: 10 });
  });

  it("shrinks the virtual padding when the window moves back up", () => {
    document.body.innerHTML =
      '<div data-pathland-id="1" data-pathland-lazy="vertical" ' +
      'data-pathland-item-count="1000" data-pathland-item-extent="64px" ' +
      'data-pathland-item-spacing="0px" data-pathland-first-item-index="0"></div>';
    const el = document.querySelector<HTMLElement>("[data-pathland-lazy]")!;
    const r = renderer();
    const padding = () => ({
      top: Number.parseFloat(el.style.paddingTop),
      bottom: Number.parseFloat(el.style.paddingBottom),
    });

    // Establish the live element's base padding (it has no SSR data attrs).
    refreshLazyWindows(r);

    el.setAttribute("data-pathland-first-item-index", "138");
    refreshLazyWindows(r);
    expect(padding()).toEqual({ top: 138 * 64, bottom: (1000 - 138) * 64 });

    // Scrolling back up shrinks the leading and grows the trailing padding.
    el.setAttribute("data-pathland-first-item-index", "84");
    refreshLazyWindows(r);
    expect(padding()).toEqual({ top: 84 * 64, bottom: (1000 - 84) * 64 });

    el.setAttribute("data-pathland-first-item-index", "138");
    refreshLazyWindows(r);
    expect(padding()).toEqual({ top: 138 * 64, bottom: (1000 - 138) * 64 });
  });

  it("reveals a focused lazy row after the virtual padding is refreshed", () => {
    document.body.innerHTML =
      '<div data-pathland-id="1" data-pathland-lazy="vertical" ' +
      'data-pathland-item-count="1000" data-pathland-item-extent="20px" ' +
      'data-pathland-item-spacing="0px" data-pathland-first-item-index="0">' +
      '<div data-pathland-id="2"></div></div>';
    const lazy = document.querySelector<HTMLElement>("[data-pathland-lazy]")!;
    const row = document.querySelector<HTMLElement>('[data-pathland-id="2"]')!;
    const r = renderer();
    r.byId.set(1, lazy);
    r.byId.set(2, row);
    let paddingAtReveal = "";
    row.scrollIntoView = vi.fn(() => {
      paddingAtReveal = lazy.style.paddingTop;
    });
    row.focus = vi.fn();

    applyBatch(
      parseBatch(
        buildBatch([
          [
            CAT_PARAMETER,
            CMD_SET_PROPERTY,
            0,
            1,
            ((VAL_U32 << 16) | PROP_FIRST_ITEM_INDEX) >>> 0,
            500,
          ],
          [CAT_META, CMD_SET_FOCUS, 0, 2, 1],
        ]),
      ),
      r,
    );

    expect(paddingAtReveal).toBe("10000px");
    expect(row.focus).toHaveBeenCalledWith({ preventScroll: true });
    expect(row.scrollIntoView).toHaveBeenCalledWith({
      block: "nearest",
      inline: "nearest",
      behavior: expect.stringMatching(/^(auto|smooth)$/),
    });
  });

  it("scrolls a lazy container to a requested item index", () => {
    document.body.innerHTML = "";
    const scroller = document.createElement("div");
    scroller.style.overflowY = "auto";
    const lazy = document.createElement("div");
    lazy.setAttribute("data-pathland-id", "1");
    lazy.setAttribute("data-pathland-lazy", "vertical");
    lazy.setAttribute("data-pathland-item-count", "1000");
    lazy.setAttribute("data-pathland-item-extent", "20px");
    lazy.setAttribute("data-pathland-item-spacing", "0px");
    lazy.setAttribute("data-pathland-first-item-index", "0");
    scroller.appendChild(lazy);
    document.body.appendChild(scroller);

    let scrollTop = 0;
    Object.defineProperty(scroller, "scrollTop", {
      configurable: true,
      get: () => scrollTop,
      set: (value: number) => {
        scrollTop = value;
      },
    });
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 200 });
    scroller.getBoundingClientRect = () =>
      ({ top: 0, left: 0, right: 200, bottom: 200, width: 200, height: 200, x: 0, y: 0 }) as DOMRect;
    lazy.getBoundingClientRect = () =>
      ({ top: -scrollTop, left: 0, right: 200, bottom: -scrollTop + 200, width: 200, height: 200, x: 0, y: -scrollTop }) as DOMRect;

    const r = renderer();
    r.byId.set(1, lazy);

    applyBatch(parseBatch(buildBatch([[CAT_META, CMD_SCROLL_TO_ITEM, 0, 1, 500, 0]])), r);

    // item 500 starts at 500 * 20 = 10000; nearest-edge reveal puts its end at
    // the viewport bottom: 10020 - 200.
    expect(scrollTop).toBe(9820);
  });
});

describe("reconnect replacement", () => {
  it("drops the old retained tree so a replacement snapshot cannot merge stale rows", () => {
    document.body.innerHTML = "";
    const scroller = document.createElement("div");
    scroller.setAttribute("data-pathland-id", "10");
    const stale = document.createElement("div");
    stale.setAttribute("data-pathland-id", "20");
    stale.textContent = "old row";
    scroller.appendChild(stale);
    document.body.appendChild(scroller);

    const r = renderer();
    r.byId.set(10, scroller);
    r.byId.set(20, stale);

    resetRenderedOutput(r);

    expect(r.byId.size).toBe(0);
    expect(scroller.parentNode).toBeNull();
    expect(document.querySelector('[data-pathland-id="20"]')).toBeNull();
  });

  it("reinserts a replacement root at the captured mount position", () => {
    document.body.innerHTML = "";
    const mount = document.createElement("div");
    mount.id = "mount";
    const before = document.createElement("span");
    before.id = "before";
    const root = document.createElement("div");
    root.setAttribute("data-pathland-id", "1");
    const stale = document.createElement("span");
    stale.setAttribute("data-pathland-id", "2");
    stale.textContent = "old";
    root.appendChild(stale);
    const after = document.createElement("span");
    after.id = "after";
    mount.append(before, root, after);
    document.body.appendChild(mount);

    const r = renderer();
    r.byId.set(1, root);
    r.byId.set(2, stale);

    resetRenderedOutput(r);
    applyBatch(
      parseBatch(
        buildBatch(
          [
            [CAT_TREE, CMD_CREATE_NODE, 0, 1, COMPONENT_VSTACK],
            [CAT_TREE, CMD_CREATE_NODE, 0, 2, COMPONENT_TEXT],
            [CAT_TREE, CMD_INSERT_CHILD, 0, 1, 2, 0],
            [CAT_PARAMETER, CMD_SET_TEXT, 0, 2, 0, 0],
          ],
          stringEntry("rebuilt"),
        ),
      ),
      r,
    );

    const replacement = mount.querySelector<HTMLElement>('[data-pathland-id="1"]');
    expect(replacement).not.toBeNull();
    expect(replacement).not.toBe(root);
    expect(replacement!.isConnected).toBe(true);
    expect(replacement!.textContent).toBe("rebuilt");
    expect(mount.children[0]).toBe(before);
    expect(mount.children[1]).toBe(replacement);
    expect(mount.children[2]).toBe(after);
    expect(root.parentNode).toBeNull();
  });

  it("captures scroll offsets and restores them as the replacement tree materializes", () => {
    document.body.innerHTML = "";
    const oldScroller = document.createElement("div");
    oldScroller.setAttribute("data-pathland-id", "10");
    document.body.appendChild(oldScroller);
    let oldScrollTop = 300;
    Object.defineProperty(oldScroller, "scrollTop", {
      configurable: true,
      get: () => oldScrollTop,
      set: (value: number) => {
        oldScrollTop = value;
      },
    });
    const r = renderer();
    r.byId.set(10, oldScroller);

    resetRenderedOutput(r);

    // The snapshot re-creates the scroller with the same id; once it can hold
    // the saved offset, the next applied batch restores it.
    const fresh = document.createElement("div");
    fresh.setAttribute("data-pathland-id", "10");
    document.body.appendChild(fresh);
    r.byId.set(10, fresh);
    let freshScrollTop = 0;
    Object.defineProperty(fresh, "scrollTop", {
      configurable: true,
      get: () => freshScrollTop,
      set: (value: number) => {
        freshScrollTop = value;
      },
    });
    Object.defineProperty(fresh, "scrollHeight", { configurable: true, value: 1000 });
    Object.defineProperty(fresh, "clientHeight", { configurable: true, value: 200 });

    applyBatch(parseBatch(buildBatch([[CAT_TREE, CMD_CREATE_NODE, 0, 99, COMPONENT_TEXT, 0]])), r);

    expect(freshScrollTop).toBe(300);
  });
});
