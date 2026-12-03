// Delta application: decode each opcode and apply it to the DOM via the
// retained `id → Node` registry. PARAMETER deltas mutate the hydrated element in
// place; TREE deltas build the element shell and insert/remove/move it; META
// deltas reset/environment.

import {
  CAT_META,
  COLOR_SCHEME_DARK,
  COLOR_SCHEME_LIGHT,
  CAT_PARAMETER,
  CAT_TREE,
  CMD_CREATE_NODE,
  CMD_DELETE_NODE,
  CMD_ENVIRONMENT,
  CMD_INSERT_CHILD,
  CMD_MOVE_CHILD,
  CMD_REMOVE_CHILD,
  CMD_RESET,
  CMD_RESET_THEME,
  CMD_SET_ATTRIBUTED_TEXT,
  CMD_SET_COLOR_SCHEME,
  CMD_SET_FOCUS,
  CMD_SET_DATE,
  CMD_SET_DESIGN_TOKEN,
  CMD_SET_PROPERTY,
  CMD_SET_TEXT,
  CMD_SET_WINDOW_METADATA,
  CMD_SCROLL_TO_ITEM,
  COMPONENT_COLOR,
  COMPONENT_DIVIDER,
  COMPONENT_GRID,
  COMPONENT_GRID_ROW,
  COMPONENT_HSTACK,
  COMPONENT_LAZY_HGRID,
  COMPONENT_LAZY_HSTACK,
  COMPONENT_LAZY_VGRID,
  COMPONENT_LAZY_VSTACK,
  COMPONENT_PICKER,
  COMPONENT_PROGRESS_VIEW,
  COMPONENT_SCROLLVIEW,
  COMPONENT_VIEW_THAT_FITS,
  COMPONENT_SHAPE,
  COMPONENT_SPACER,
  COMPONENT_TEXT,
  COMPONENT_VSTACK,
  WINDOW_DESCRIPTION,
  WINDOW_LOCALE,
  WINDOW_TITLE,
  COMPONENT_VIDEO,
  COMPONENT_ZSTACK,
  LISTEN_VISIBLE_RANGE,
  PROP_ALIGNMENT,
  PROP_BINDING_ID,
  PROP_MEDIA_CONTROLLER_ID,
  PROP_MEDIA_SOURCE,
  PROP_MEDIA_MUTED,
  PROP_MEDIA_LOOP,
  PROP_MEDIA_RATE,
  PROP_COLOR,
  PROP_COLOR_VALUE,
  PROP_ENABLED,
  PROP_FONT_DESIGN,
  PROP_FONT_FAMILY,
  PROP_FONT_SIZE,
  PROP_FONT_STYLE,
  PROP_FONT_WEIGHT,
  PROP_GRID_COLUMNS,
  PROP_GRID_ROWS,
  PROP_GRID_TRACKS,
  PROP_IMAGE_SOURCE,
  PROP_IS_INDETERMINATE,
  PROP_LABEL,
  PROP_ICON_NAME,
  PROP_MEDIA_POSITION,
  PROP_MEDIA_VOLUME,
  PROP_NAV_CHROME,
  PROP_NAV_DEPTH,
  PROP_PLAYBACK_STATE,
  PROP_PROGRESS,
  PROP_PROMPT,
  PROP_ROLE,
  PROP_ROUTE,
  PROP_SELECTED,
  PROP_SCROLL_AXIS,
  PROP_SELECTION,
  PROP_STRIKETHROUGH,
  PROP_TEXT,
  PROP_TEXT_STYLE,
  PROP_UNDERLINE,
  PROP_VALUE,
  VAL_COLOR,
  VAL_DESIGN_TOKEN,
  VAL_ENUM,
  VAL_F32,
  VAL_I32,
  VAL_LIST,
  VAL_STRING,
  VAL_U8,
  VAL_U32,
} from "./constants";
import type { AttributedText, Batch, Opcode, TextRunAttribute } from "./plpl";
import {
  ProtocolError,
  attributedSegments,
  readAttributed,
  readList,
  readString,
} from "./plpl";
import { childrenContainer, createElement } from "./elements";
import { alignHCss, alignVCss, applyEnabled, applyProperty, applyTokenRefProperty, updateRangeFill } from "./classes";
import { createTokenSink, applyDesignToken, type DesignTokenSink } from "./tokens";import {
  encodeFittedChanged,
  encodeVisibleRange,
  encodeMediaDurationChanged,
  encodeMediaEnded,
  encodeMediaPlayStateChanged,
  encodeMediaTimeUpdated,
  encodeMediaVolumeChanged,
} from "./events";
import {
  GENERIC_COMPONENTS,
  NATIVE_ROLE_COMPONENTS,
  ariaRole,
  textTag,
} from "./generated/role-spec";
import { argbToHex, argbToRgba, daysToIso, f32FromBits, millisToTime } from "./format";
import { isRangeInFlight } from "./inFlight";
import { log } from "./log";
import { applyTextStyle, copyTypography, textStyleByNode } from "./typography";
import { setIcon } from "./icons";

/** Component type per retained node, so PARAMETER/TREE application can special-case
 *  per component (a ZSTACK child's absolute positioning, a ProgressView's
 *  spinner/progress morph) without baking it into the DOM. */
const componentByNode = new WeakMap<Node, number>();

/**
 * Scroll offsets captured when the renderer discards its output for a reconnect
 * replacement snapshot, keyed by node id. Restored as the replacement tree
 * materializes (best-effort across batches), then removed.
 */
const pendingScrollRestore = new Map<number, { left: number; top: number }>();

/** Where a discarded rendered root should be reattached after a replacement. */
interface RootAnchor {
  parent: Node;
  index: number;
}

/**
 * The top-level root's mount position captured by {@link resetRenderedOutput},
 * keyed by renderer so independent renderers/tests never share it. The first
 * node created after the reset becomes the replacement root candidate.
 */
const rootAnchors = new WeakMap<DomRenderer, RootAnchor>();
const rootCandidates = new WeakMap<DomRenderer, Node>();

/** Flex stacks (main axis horizontal). */
const STACK_MAIN_HORIZONTAL = new Set([COMPONENT_HSTACK, COMPONENT_LAZY_HSTACK]);
/** Flex stacks (main axis vertical). */
const STACK_MAIN_VERTICAL = new Set([COMPONENT_VSTACK, COMPONENT_LAZY_VSTACK]);
/** Hug-to-content containers that propagate a FILL descendant up (LAYOUT.md). */
const PROPAGATING = new Set([
  COMPONENT_VSTACK,
  COMPONENT_HSTACK,
  COMPONENT_ZSTACK,
  COMPONENT_LAZY_VSTACK,
  COMPONENT_LAZY_HSTACK,
]);

function hasFiniteMax(el: HTMLElement, horizontal: boolean): boolean {
  const raw = horizontal ? el.style.maxWidth : el.style.maxHeight;
  if (!raw) {
    return false;
  }
  const value = Number.parseFloat(raw);
  return Number.isFinite(value) && value >= 0;
}

function scrollHorizontal(el: HTMLElement): boolean {
  return el.getAttribute("data-pathland-scroll-axis") === "horizontal";
}

/** Whether `el` is effectively FILL-sized on `horizontal` (LAYOUT.md §fill
 *  propagation, SwiftUI/Compose parity): FILL itself (`width/height:100%`), a
 *  layout-greedy primitive, or a Hug container whose subtree carries one. A
 *  Fixed px box or a finite MAX bound caps the subtree. `mainAxis` = whether the
 *  axis is the element's parent's main axis (governs SPACER/DIVIDER greediness).
 *  A component-less shell (a ZStack child wrapper) is transparent. */
function fillsAxis(el: Element, horizontal: boolean, mainAxis: boolean): boolean {
  const html = el as HTMLElement;
  if (hasFiniteMax(html, horizontal)) {
    return false; // bounded fill: cap, never unbounded propagation
  }
  const comp = componentByNode.get(el) ?? 0;
  if (comp === COMPONENT_SCROLLVIEW || el.hasAttribute("data-pathland-scroll-axis")) {
    const scrollH = scrollHorizontal(html);
    if (scrollH === horizontal) {
      return true; // greedy on its scroll axis only
    }
    const content = html.firstElementChild;
    return content instanceof HTMLElement && fillsAxis(content, horizontal, false);
  }
  if (comp === 0) {
    return Array.from(el.children).some(
      (c) => c instanceof HTMLElement && fillsAxis(c, horizontal, mainAxis),
    );
  }
  const style = html.style;
  const hint = horizontal ? style.width : style.height;
  if (hint === "100%") {
    return true;
  }
  if (hint !== "") {
    return false; // a Fixed px box bounds its subtree
  }
  const greedy =
    comp === COMPONENT_COLOR ||
    (comp === COMPONENT_SPACER && mainAxis) ||
    (comp === COMPONENT_DIVIDER && !mainAxis);
  if (greedy) {
    return true;
  }
  if (!PROPAGATING.has(comp)) {
    return false;
  }
  const childMain = STACK_MAIN_HORIZONTAL.has(comp)
    ? horizontal
    : STACK_MAIN_VERTICAL.has(comp)
      ? !horizontal
      : false;
  return Array.from(el.children).some(
    (c) => c instanceof HTMLElement && fillsAxis(c, horizontal, childMain),
  );
}

/** Derived layout pass (LAYOUT.md): fill propagation (a Hug stack/ZStack with a
 *  FILL descendant becomes FILL on that axis), ZStack hug-to-largest-child
 *  sizing, cross-axis `align-self:stretch` for FILL children, and ZStack child
 *  positioning. Mirrors the Rust SSR renderer's whole-tree layout decisions;
 *  runs after every batch so a delta leaves the derived styles consistent. */
function applyLayout(r: DomRenderer): void {
  const els = Array.from(r.byId.values()).filter(
    (n): n is HTMLElement => n instanceof HTMLElement,
  );
  // ScrollView main-axis fill: greedy on SCROLL_AXIS only; the parent stack's
  // derived pass owns cross-axis stretch.
  for (const el of els) {
    const comp = componentByNode.get(el) ?? 0;
    if (comp !== COMPONENT_SCROLLVIEW && !el.hasAttribute("data-pathland-scroll-axis")) {
      continue;
    }
    const horizontalScroll = scrollHorizontal(el);
    const parent = el.parentElement;
    const parentComp = parent ? componentByNode.get(parent) ?? 0 : 0;
    const parentMain = STACK_MAIN_HORIZONTAL.has(parentComp)
      ? true
      : STACK_MAIN_VERTICAL.has(parentComp)
        ? false
        : null;
    if (parentMain === null) {
      // Root/non-stack parent: retain the legacy fill behavior.
      el.style.flex = "1 1 auto";
      el.style.alignSelf = "stretch";
    } else if (parentMain === horizontalScroll) {
      el.style.flex = "1 1 auto";
    } else {
      el.style.flex = "";
    }
  }
  // Phase 1: container fill propagation + ZStack sizing + grid cell alignment.
  for (const el of els) {
    const comp = componentByNode.get(el) ?? 0;
    if (!PROPAGATING.has(comp) && !isGridComponent(comp)) {
      continue;
    }
    if (STACK_MAIN_HORIZONTAL.has(comp) || STACK_MAIN_VERTICAL.has(comp)) {
      const mainH = STACK_MAIN_HORIZONTAL.has(comp);
      if (el.style.width === "" && fillsAxis(el, true, mainH)) {
        el.style.width = "100%";
      }
      if (el.style.height === "" && fillsAxis(el, false, !mainH)) {
        el.style.height = "100%";
      }
    } else if (comp === COMPONENT_ZSTACK) {
      if (el.style.width === "") {
        el.style.width = fillsAxis(el, true, false) ? "100%" : "max-content";
      }
      if (el.style.height === "") {
        el.style.height = fillsAxis(el, false, false) ? "100%" : "max-content";
      }
      // Position each child shell per the ZSTACK ALIGNMENT (2D code, both axes).
      const hToken = el.style.justifyItems || "start";
      const vToken = el.style.alignItems || "start";
      for (const w of Array.from(el.children)) {
        if (!(w instanceof HTMLElement)) {
          continue;
        }
        w.style.justifySelf = fillsAxis(w, true, false) ? "stretch" : hToken;
        w.style.alignSelf = fillsAxis(w, false, false) ? "stretch" : vToken;
        // The child's Z_INDEX orders its shell (the grid item) among the
        // overlapping siblings — the shell is what participates in stacking,
        // not the child (a plain block inside it). EVERY shell gets an explicit
        // z-index (the child's, else 0) so overlapping grid items paint
        // deterministically in every browser (WebKit paints a non-fill grid
        // item below a full-area sibling when both are z-index:auto). Mirrors
        // the Rust SSR.
        const inner = w.firstElementChild;
        const innerZ = inner instanceof HTMLElement ? inner.style.zIndex : "";
        w.style.zIndex = innerZ || "0";
      }
    } else if (isGridComponent(comp)) {
      // Position each cell shell per the grid ALIGNMENT (2D code) on both axes
      // (spec §grid model): a FILL-sized / greedy cell stretches to fill its
      // track. Explicit rows (spec §GridRow): a GRID_ROW starts a new row; bare
      // cells auto-flow, advancing after the effective column count
      // (GRID_COLUMNS or the widest row) — short rows leave trailing columns
      // empty.
      const hToken = el.style.justifyItems || "start";
      const vToken = el.style.alignItems || "start";
      const children = Array.from(el.children).filter(
        (c): c is HTMLElement => c instanceof HTMLElement,
      );
      const explicitRows = children.some(
        (c) => componentByNode.get(c) === COMPONENT_GRID_ROW,
      );
      const parseCount = (s: string): number | null => {
        const m = /repeat\(\s*(\d+)/.exec(s);
        return m ? Number(m[1]) : null;
      };
      const setShell = (shell: HTMLElement, row: number, col: number): void => {
        if (explicitRows) {
          shell.style.gridRow = String(row + 1);
          shell.style.gridColumn = String(col + 1);
        }
        shell.style.justifySelf = fillsAxis(shell, true, false) ? "stretch" : hToken;
        shell.style.alignSelf = fillsAxis(shell, false, false) ? "stretch" : vToken;
        // The cell's Z_INDEX orders its shell (the grid item); see the ZSTACK note.
        const inner = shell.firstElementChild;
        shell.style.zIndex = inner instanceof HTMLElement ? inner.style.zIndex : "";
      };
      if (!explicitRows) {
        for (const w of children) {
          setShell(w, 0, 0);
        }
      } else {
        let cols = parseCount(el.style.gridTemplateColumns);
        let width = cols ?? 0;
        let run = 0;
        for (const c of children) {
          if (componentByNode.get(c) === COMPONENT_GRID_ROW) {
            width = Math.max(width, c.children.length);
            run = 0;
          } else {
            run += 1;
            width = Math.max(width, run);
          }
        }
        width = Math.max(width, 1);
        if (cols === null) {
          el.style.gridTemplateColumns = `repeat(${width},minmax(0,1fr))`;
          cols = width;
        }
        const columns = cols ?? width;
        let row = 0;
        let col = 0;
        for (const c of children) {
          if (componentByNode.get(c) === COMPONENT_GRID_ROW) {
            if (col > 0) {
              row += 1;
            }
            col = 0;
            for (const shell of Array.from(c.children).filter(
              (s): s is HTMLElement => s instanceof HTMLElement,
            )) {
              setShell(shell, row, col);
              col += 1;
            }
            row += 1;
            col = 0;
          } else {
            if (col >= columns) {
              row += 1;
              col = 0;
            }
            setShell(c, row, col);
            col += 1;
          }
        }
      }
    }
  }
  // Phase 2: cross-axis FILL children in a stack stretch via align-self.
  for (const el of els) {
    const parent = el.parentElement;
    if (!parent) {
      continue;
    }
    const parentComp = componentByNode.get(parent) ?? 0;
    const mainH = STACK_MAIN_HORIZONTAL.has(parentComp);
    if (!STACK_MAIN_HORIZONTAL.has(parentComp) && !STACK_MAIN_VERTICAL.has(parentComp)) {
      continue;
    }
    const comp = componentByNode.get(el) ?? 0;
    if (comp === COMPONENT_VIEW_THAT_FITS) {
      // A fit slot is size-taking on both axes (LAYOUT.md); its base style is
      // align-self:stretch, independent of fill propagation.
      el.style.alignSelf = "stretch";
    } else if (fillsAxis(el, !mainH, false)) {
      el.style.alignSelf = "stretch";
    } else if (el.style.alignSelf === "stretch") {
      // A bounded/non-fill child is positioned by the parent's ALIGNMENT.
      el.style.alignSelf = "";
    }
  }
}

/** The last `ROLE` code applied per element (morphing needs both role and text
 *  style to resolve the effective tag). */
const roleByNode = new WeakMap<HTMLElement, number>();

/** The retained `node id → DOM Node` registry the renderer works against. */
export interface DomRenderer {
  byId: Map<number, Node>;
  /**
   * The document title the SSR page shipped with. A `WINDOW_TITLE` clear (empty
   * string) restores this renderer default.
   */
  defaultTitle?: string;
  /**
   * Optional hook invoked when a slot's `ROUTE` property changes — the host wires it
   * to `history.pushState` so the browser URL mirrors the app's navigation (spec
   * DSL.md §4.5). Not called on hydrate (the URL is already correct).
   */
  onRoute?: (path: string) => void;
  /**
   * Optional hook invoked when the renderer's default back button (a
   * `PlatformDefault` nav slot at depth > 1) is clicked — the host wires it to a
   * `NAVIGATE` event with no URL, so the app pops its own back-stack (spec DSL.md
   * §4.5). Null/absent when the slot is `Custom` chrome or at depth 1.
   */
  onNavigateBack?: () => void;
  /** Optional design-token sink (defaults to document-root CSS variables). */
  tokenSink?: DesignTokenSink;
  /**
   * Optional media-event sink: the host wires it to `transport.send` so a bound
   * `MEDIA_CONTROLLER`'s media element can report play/pause/time/ended/volume
   * (host → guest).
   */
  onMediaEvent?: (batch: Uint8Array) => void;
  /**
   * Optional fit-event sink: the host wires it to `transport.send` so a
   * `VIEW_THAT_FITS` slot can report its derived fit index (`FIT_CHANGED`).
   */
  onFitEvent?: (batch: Uint8Array) => void;
  /**
   * Optional visible-range sink: the host wires it to `transport.send` so a
   * windowed lazy stack can report its visible absolute index range
   * (`VISIBLE_RANGE`).
   */
  onVisibleRangeEvent?: (batch: Uint8Array) => void;
}

/** Hard cap on live hydrated nodes (a hostile stream cannot grow the DOM unbounded). */
const MAX_NODES = 100_000;

/** Every value type the wire may carry in a `SET_PROPERTY` opcode. `0` is the
 *  historical "unspecified" fallback used by a few property paths. */
const KNOWN_VALUE_TYPES = new Set<number>([
  0,
  VAL_U8,
  VAL_U32,
  VAL_I32,
  VAL_F32,
  VAL_STRING,
  VAL_ENUM,
  VAL_COLOR,
  VAL_DESIGN_TOKEN,
  VAL_LIST,
]);

/**
 * Structurally validate a batch before applying any mutation. A malformed batch
 * is rejected atomically (no half-applied DOM), and unknown value types can no
 * longer fall through into the numeric property path.
 */
function validateBatch(batch: Batch, renderer: DomRenderer): void {
  let created = 0;
  for (const op of batch.opcodes) {
    switch (op.category) {
      case CAT_TREE:
        if (op.command === CMD_CREATE_NODE) {
          if (op.b > 0xffff) {
            throw new ProtocolError(`invalid component id ${op.b}`);
          }
          created++;
        }
        break;
      case CAT_PARAMETER:
        validateParameter(op, batch.strings);
        break;
      case CAT_META:
        if (op.command === CMD_SET_WINDOW_METADATA) {
          readString(batch.strings, op.b);
        }
        break;
      default:
        break;
    }
  }
  if (renderer.byId.size + created > MAX_NODES) {
    throw new ProtocolError("node limit exceeded");
  }
}

function validateParameter(op: Opcode, strings: Uint8Array): void {
  switch (op.command) {
    case CMD_SET_TEXT:
      readString(strings, op.b);
      break;
    case CMD_SET_DESIGN_TOKEN: {
      readString(strings, op.a); // token path
      if ((op.b & 0xff) === VAL_STRING) {
        readString(strings, op.c); // string-valued token override
      }
      break;
    }
    case CMD_SET_ATTRIBUTED_TEXT:
      readAttributed(strings, op.b);
      break;
    case CMD_SET_PROPERTY: {
      const valueType = (op.b >>> 16) & 0xff;
      if (!KNOWN_VALUE_TYPES.has(valueType)) {
        throw new ProtocolError(`unknown value type ${valueType}`);
      }
      if (valueType === VAL_STRING || valueType === VAL_DESIGN_TOKEN) {
        readString(strings, op.c);
      } else if (valueType === VAL_LIST) {
        readList(strings, op.c);
      }
      break;
    }
    default:
      break;
  }
}

/** Browser focus captured across a batch so DOM moves do not drop the caret. */
interface FocusSnapshot {
  element: HTMLElement;
  start: number | null;
  end: number | null;
  direction: "forward" | "backward" | "none" | null;
}

function captureFocus(): FocusSnapshot | null {
  const active = document.activeElement;
  if (
    !(active instanceof HTMLElement) ||
    active === document.body ||
    active === document.documentElement ||
    !active.isConnected
  ) {
    return null;
  }
  let start: number | null = null;
  let end: number | null = null;
  let direction: FocusSnapshot["direction"] = null;
  if (active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement) {
    try {
      start = active.selectionStart;
      end = active.selectionEnd;
      direction = active.selectionDirection;
    } catch {
      // Some input types (e.g. range, color) reject selection APIs.
    }
  }
  return { element: active, start, end, direction };
}

/**
 * Re-establish focus after a structural batch.
 *
 * A keyed lazy window slides by removing rows above the viewport and then
 * MOVING every surviving row to its new index. Moving a focused element
 * (removeChild + insertBefore) blurs it in Chromium/WebKit, so keyboard
 * navigation inside a scrolling list would silently drop focus and the next
 * arrow key would go nowhere. The app's explicit `SET_FOCUS` request still wins;
 * otherwise we restore the element that was focused before the batch.
 */
function restoreFocus(
  snapshot: FocusSnapshot | null,
  explicit: HTMLElement | null | undefined,
): void {
  const target = explicit === undefined ? snapshot?.element ?? null : explicit;
  if (!target || !target.isConnected) {
    return;
  }
  if (document.activeElement !== target) {
    target.focus({ preventScroll: true });
  }
  if (
    snapshot &&
    target === snapshot.element &&
    snapshot.start !== null &&
    snapshot.end !== null &&
    (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)
  ) {
    try {
      target.setSelectionRange(snapshot.start, snapshot.end, snapshot.direction ?? undefined);
    } catch {
      // The control type may not support selection ranges.
    }
  }
}

/** Apply every opcode in a batch to the DOM (TREE structure + PARAMETER/META deltas). */
export function applyBatch(batch: Batch, renderer: DomRenderer): void {
  validateBatch(batch, renderer);
  const focusSnapshot = captureFocus();
  // `undefined` = no focus request in this batch; `null` = explicit blur/invalid.
  let explicitFocus: HTMLElement | null | undefined;
  // A lazy reveal request, applied after layout/padding so its virtual offset
  // reflects the batch's final window.
  let pendingScrollTo: { element: HTMLElement; index: number; alignment: number } | null = null;
  // SSR snapshot fit slots (`data-pathland-fit-cands`) touched by a structural
  // removal in this batch. The gate is torn down AFTER the whole batch, gated on
  // the slot's FINAL state (issue #141): a removal that does NOT reduce the slot
  // to a single live candidate (e.g. a band-crossing fit swap dropping a child
  // inside a candidate) must leave the gate intact — unwrapping it eagerly would
  // expose every candidate (the "all branches rendered" bug).
  const touchedFitGates = new Set<HTMLElement>();
  for (let i = 0; i < batch.opcodes.length; i++) {
    const op = batch.opcodes[i]!;
    try {
      switch (op.category) {
        case CAT_TREE:
          applyTree(op, renderer, touchedFitGates);
          break;
        case CAT_PARAMETER:
          applyStyle(op, batch.strings, renderer);
          break;
        case CAT_META:
          applyMeta(op, batch.strings, renderer);
          if (op.command === CMD_SET_FOCUS) {
            const target = op.b !== 0 ? renderer.byId.get(op.a) : null;
            explicitFocus = target instanceof HTMLElement ? target : null;
          } else if (op.command === CMD_SCROLL_TO_ITEM) {
            const target = renderer.byId.get(op.a);
            if (target instanceof HTMLElement) {
              pendingScrollTo = { element: target, index: op.b, alignment: op.c };
            }
          }
          break;
        default:
          break;
      }
    } catch (err) {
      // The batch is a renderer-consuming instruction stream; an empty catch
      // would hide a structural bug. Log the exact op for remote diagnosis,
      // then rethrow (the host's handleMessage surfaces it).
      const el = renderer.byId.get(op.a);
      const where = el instanceof Element
        ? `${el.tagName.toLowerCase()}#${el.getAttribute("data-pathland-id")}.${el.className}`
        : String(el);
      console.error(
        `[pathland] applyBatch failed at op ${i}/${batch.opcodes.length} ` +
        `cat=${op.category} cmd=${op.command} a=${op.a} b=${op.b} c=${op.c} target=${where}`, err);
      throw err;
    }
  }
  for (const slot of touchedFitGates) {
    reconcileFitGate(slot);
  }
  // A reconnect replacement builds a detached tree (the snapshot has no
  // INSERT_CHILD for the root). Reattach the replacement root before layout and
  // lazy-window measurement, otherwise the page stays blank even though the
  // entire new tree exists in `byId`.
  restoreReplacementRoot(renderer);
  // Derived layout (fill propagation, ZStack sizing/positioning, cross-axis
  // align-self) — mirrors the Rust SSR renderer's whole-tree decisions.
  applyLayout(renderer);
  // Refresh virtual padding before revealing: a lazy window slides by changing
  // the container's leading/trailing padding, so the pre-refresh geometry is
  // stale for both scroll-to-item and focus reveal. When an explicit scroll is
  // pending, only pad first: reporting the pre-scroll range would send the
  // engine a stale window.
  if (pendingScrollTo) {
    refreshLazyPaddings();
  } else {
    refreshLazyWindows(renderer);
  }
  // A reconnect replacement rebuilds the tree from scratch; restore any captured
  // scroll offsets once their (re-created) elements exist, then re-report the
  // lazy windows from the restored position.
  const restoredScroll = restorePendingScroll(renderer);
  if (pendingScrollTo) {
    scrollLazyToItem(pendingScrollTo.element, pendingScrollTo.index, pendingScrollTo.alignment);
  }
  // Restore focus before reporting lazy ranges: a row move must not turn into a
  // spurious `FOCUS_CHANGED(false)` that lets a scroll report reset the app's
  // focused index.
  restoreFocus(focusSnapshot, explicitFocus);
  if (pendingScrollTo || restoredScroll) {
    refreshLazyWindows(renderer, true);
  } else if (explicitFocus instanceof HTMLElement) {
    revealTarget(explicitFocus);
  }
}

/** The outermost rendered element: attached first, detached as a fallback. */
function renderedRoot(r: DomRenderer): Node | null {
  const registered = new Set<Node>(r.byId.values());
  let detached: Node | null = null;
  for (const node of r.byId.values()) {
    if (!node.parentNode) {
      detached ??= node;
      continue;
    }
    if (!registered.has(node.parentNode)) {
      return node;
    }
  }
  return detached;
}

/** Insert the first node created after a reset at its captured root position. */
function restoreReplacementRoot(r: DomRenderer): void {
  const anchor = rootAnchors.get(r);
  const candidate = rootCandidates.get(r);
  rootCandidates.delete(r);
  if (!candidate) {
    return;
  }
  if (candidate.parentNode) {
    rootAnchors.delete(r);
    return;
  }
  if (!Array.from(r.byId.values()).includes(candidate)) {
    return;
  }
  rootAnchors.delete(r);
  if (!anchor) {
    return;
  }
  const parent = anchor.parent.isConnected ? anchor.parent : document.body;
  const index = Math.max(0, Math.min(anchor.index, parent.childNodes.length));
  parent.insertBefore(candidate, parent.childNodes[index] ?? null);
}

/**
 * Discard the renderer's retained output (its own cache of the opcode stream).
 *
 * A reconnect creates a fresh server session, so the previous tree's ids and
 * lazy window no longer describe the same nodes. The resync snapshot is a mount
 * stream for the new tree; applying it as an in-place merge would leave stale
 * rows (the scrambled lazy-list bug). Reset first, then rebuild from the
 * snapshot. This clears rendered output only — application state lives on the
 * server, and renderer-global theme/token overrides survive.
 *
 * `captureScroll` records scroll offsets for the replacement pass; an explicit
 * `META::RESET` (the server asking for a clean slate) does not restore them.
 */
export function resetRenderedOutput(r: DomRenderer, captureScroll = true): void {
  const root = renderedRoot(r);
  if (root) {
    const parent = root.parentNode;
    rootAnchors.set(r, {
      parent: parent ?? document.body,
      index: parent ? Array.prototype.indexOf.call(parent.childNodes, root) : document.body.childNodes.length,
    });
  } else {
    rootAnchors.delete(r);
  }
  rootCandidates.delete(r);
  pendingScrollRestore.clear();
  if (captureScroll) {
    for (const [id, el] of r.byId) {
      if (!(el instanceof HTMLElement)) {
        continue;
      }
      const left = el.scrollLeft;
      const top = el.scrollTop;
      if ((left > 0 || top > 0) && Number.isFinite(left) && Number.isFinite(top)) {
        pendingScrollRestore.set(id, { left, top });
      }
    }
  }
  for (const el of Array.from(r.byId.values())) {
    if (el instanceof Element) {
      purgeSubtreeRegistry(el, r);
    }
    if (el.parentNode) {
      el.parentNode.removeChild(el);
    }
  }
  r.byId.clear();
  // Controller ids belong to the replaced tree; the new snapshot re-creates them.
  mediaRegistry.clear();
}

function prefersReducedMotion(): boolean {
  return typeof window !== "undefined"
    && typeof window.matchMedia === "function"
    && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/**
 * Focus a guest-requested target without the browser's default focus scrolling
 * (Chromium centers the element, which reads as a half-viewport jump in a long
 * list). The reveal is deferred until the batch's layout and lazy virtual
 * padding are final; see `revealTarget`.
 */
function focusTarget(target: HTMLElement): void {
  target.focus({ preventScroll: true });
}

// @ref spec/EVENTS.md#focus-reveal [implements] — deferred nearest-edge reveal
/** Reveal a focused target by scrolling only the nearest edge into view. */
function revealTarget(target: HTMLElement): void {
  if (!target.isConnected || typeof target.scrollIntoView !== "function") {
    return;
  }
  target.scrollIntoView({
    block: "nearest",
    inline: "nearest",
    behavior: prefersReducedMotion() ? "auto" : "smooth",
  });
}

// @ref spec/OPCODE.md#meta-0x04 [implements] — META::SCROLL_TO_ITEM
/**
 * Reveal a lazy item by scrolling its nearest viewport. The item may not be in
 * the DOM; the container's virtual metadata supplies its offset
 * (`META::SCROLL_TO_ITEM`, spec/EVENTS.md §Focus reveal).
 */
function scrollLazyToItem(el: HTMLElement, index: number, alignment: number): void {
  if (!el.hasAttribute("data-pathland-lazy")) {
    return;
  }
  const axis = el.getAttribute("data-pathland-lazy");
  const count = lazyNumber(el, "pathlandItemCount");
  const extent = lazyNumber(el, "pathlandItemExtent");
  const spacing = Math.max(0, lazyNumber(el, "pathlandItemSpacing"));
  if (axis == null || !(count > 0) || !(extent > 0) || !Number.isFinite(index)) {
    return;
  }
  const tracks = Math.max(1, lazyNumber(el, "pathlandLazyTracks", 1));
  const grid = el.hasAttribute("data-pathland-lazy-grid");
  const unit = grid ? Math.floor(index / tracks) : index;
  const stride = extent + spacing;
  let itemOffset: number;
  let itemExtent = extent;
  const extents = grid ? null : lazyExtents(el);
  if (extents) {
    const first = lazyNumber(el, "pathlandFirstItemIndex");
    const firstOffset = lazyNumber(el, "pathlandFirstItemOffset", first * stride);
    if (index >= first && index < first + extents.length) {
      let cursor = firstOffset;
      for (let i = 0; i < index - first; i++) {
        cursor += extents[i]! + spacing;
      }
      itemOffset = cursor;
      itemExtent = extents[index - first]!;
    } else {
      itemOffset = index * stride;
    }
  } else {
    itemOffset = unit * stride;
  }

  const scroller = nearestScroller(el);
  const rect = el.getBoundingClientRect();
  const vertical = axis !== "horizontal";
  if (scroller) {
    const scrollRect = scroller.getBoundingClientRect();
    const elementOffset = vertical
      ? rect.top - scrollRect.top + scroller.scrollTop
      : rect.left - scrollRect.left + scroller.scrollLeft;
    const viewportStart = vertical ? scroller.scrollTop : scroller.scrollLeft;
    const viewportSize = vertical ? scroller.clientHeight : scroller.clientWidth;
    const itemStart = elementOffset + itemOffset;
    const target = lazyScrollTarget(itemStart, itemExtent, viewportStart, viewportSize, alignment);
    if (target == null) {
      return;
    }
    if (vertical) {
      scroller.scrollTop = target;
    } else {
      scroller.scrollLeft = target;
    }
    return;
  }

  const elementOffset = vertical
    ? rect.top + window.scrollY
    : rect.left + window.scrollX;
  const viewportStart = vertical ? window.scrollY : window.scrollX;
  const viewportSize = vertical ? window.innerHeight : window.innerWidth;
  const target = lazyScrollTarget(
    elementOffset + itemOffset,
    itemExtent,
    viewportStart,
    viewportSize,
    alignment,
  );
  if (target == null) {
    return;
  }
  window.scrollTo(vertical ? { top: target, behavior: "auto" } : { left: target, behavior: "auto" });
}

/** The scroll offset that satisfies the alignment, or null when already visible. */
function lazyScrollTarget(
  itemStart: number,
  itemExtent: number,
  viewportStart: number,
  viewportSize: number,
  alignment: number,
): number | null {
  const itemEnd = itemStart + itemExtent;
  switch (alignment) {
    case 1:
      return itemStart;
    case 2:
      return itemStart - Math.max(0, viewportSize - itemExtent) / 2;
    case 3:
      return itemEnd - viewportSize;
    default:
      if (itemStart < viewportStart) {
        return itemStart;
      }
      if (itemEnd > viewportStart + viewportSize) {
        return itemEnd - viewportSize;
      }
      return null;
  }
}

function applyMeta(op: Opcode, strings: Uint8Array, r: DomRenderer): void {
  switch (op.command) {
    case CMD_RESET:
      resetRenderedOutput(r, false);
      break;
    case CMD_SET_COLOR_SCHEME: {
      const root = document.documentElement;
      if (op.a === COLOR_SCHEME_LIGHT) {
        root.dataset.pathlandScheme = "light";
      } else if (op.a === COLOR_SCHEME_DARK) {
        root.dataset.pathlandScheme = "dark";
      } else {
        delete root.dataset.pathlandScheme;
      }
      break;
    }
    case CMD_RESET_THEME:
      (r.tokenSink ??= createTokenSink()).reset();
      break;
    case CMD_SET_WINDOW_METADATA: {
      // Renderer-global surface metadata (spec/OPCODE.md §Window metadata). The
      // browser mapping: title → document.title, description → meta description,
      // locale → <html lang>. An empty value clears the field.
      const value = readString(strings, op.b);
      switch (op.a) {
        case WINDOW_TITLE:
          document.title = value || (r.defaultTitle ?? "Pathland");
          break;
        case WINDOW_DESCRIPTION:
          setMetaDescription(value);
          break;
        case WINDOW_LOCALE:
          if (value) {
            document.documentElement.lang = value;
          } else {
            document.documentElement.removeAttribute("lang");
          }
          break;
        default:
          break;
      }
      break;
    }
    case CMD_SET_FOCUS: {
      // @ref spec/OPCODE.md#focus-requests [implements] — focus/clear by node id
      // Guest → host focus request (spec/EVENTS.md §Keyboard): focus by node id.
      if (op.b === 0) {
        if (op.a === 0) {
          const active = document.activeElement;
          if (
            active instanceof HTMLElement &&
            active !== document.body &&
            active !== document.documentElement
          ) {
            active.blur();
          }
        } else {
          const target = r.byId.get(op.a);
          if (target instanceof HTMLElement && document.activeElement === target) {
            target.blur();
          }
        }
        break;
      }
      const target = r.byId.get(op.a);
      if (target instanceof HTMLElement) {
        focusTarget(target);
      }
      break;
    }
    case CMD_ENVIRONMENT:
    default:
      break;
  }
}

/** Update (or remove, for an empty value) the document's meta description. */
function setMetaDescription(value: string): void {
  const existing = document.head.querySelector<HTMLMetaElement>('meta[name="description"]');
  if (!value) {
    existing?.remove();
    return;
  }
  const meta = existing ?? document.createElement("meta");
  if (!existing) {
    meta.setAttribute("name", "description");
    document.head.appendChild(meta);
  }
  meta.setAttribute("content", value);
}

/** The node actually inserted into a parent's container: ZStack children are
 *  wrapped in a `grid-area:1/1` cell shell, grid cells (a GRID's bare children
 *  or a GRID_ROW's children) in an auto-placed cell shell (the layout pass sets
 *  their `justify-self`/`align-self` and explicit `grid-row`/`grid-column` from
 *  the container's structure/ALIGNMENT — mirrors the Rust SSR renderer), a
 *  GRID_ROW itself inserts directly (it is the row container, not a cell);
 *  everything else inserts directly. */
function placedChild(parent: Node, child: Node): Node {
  if (child instanceof HTMLElement) {
    const parentComp = componentByNode.get(parent);
    if (parentComp === COMPONENT_ZSTACK) {
      const wrapper = document.createElement("div");
      wrapper.style.gridArea = "1/1";
      wrapper.appendChild(child);
      return wrapper;
    }
    if (isGridComponent(parentComp) || parentComp === COMPONENT_GRID_ROW) {
      if (componentByNode.get(child) === COMPONENT_GRID_ROW) {
        return child; // a row container is a grid child, not a cell
      }
      const wrapper = document.createElement("div");
      wrapper.appendChild(child);
      return wrapper;
    }
  }
  return child;
}

/** Materialize a PICKER's child TEXT node as a native `<option>` (the Rust SSR
 *  renderer emits `<option data-pathland-id="{child}" value="{index}">` per
 *  child). The option keeps the child's id so its PARAMETER deltas resolve to it. */
function pickerOption(child: HTMLElement): HTMLElement {
  const opt = document.createElement("option");
  opt.textContent = child.textContent ?? "";
  const id = child.getAttribute("data-pathland-id");
  if (id) {
    opt.setAttribute("data-pathland-id", id);
  }
  return opt;
}

/** Keep a PICKER's option `value` attributes aligned with their index (the SSR
 *  renderer's `<option value="{i}">` scheme). */
function renumberPickerOptions(container: Node): void {
  if (!(container instanceof HTMLSelectElement)) {
    return;
  }
  Array.from(container.options).forEach((o, i) => {
    o.value = String(i);
  });
}

function applyTree(op: Opcode, r: DomRenderer, touchedFitGates: Set<HTMLElement>): void {
  // N→1 fit-slot reconcile (issue #141): the server's SSR snapshot carried EVERY
  // candidate behind CSS `@container` gated wrappers (`data-pathland-fit-cands`).
  // The downgrade to a single selected child is signalled by REMOVING a candidate
  // (a `REMOVE_CHILD`/`DELETE_NODE` on the slot). Record the touched slot and
  // reconcile it AFTER the batch (`reconcileFitGate`), once the REMOVE/DELETE
  // deltas have applied: only a slot that actually ended up with a single live
  // candidate is the downgrade — a removal that merely drops a child inside a
  // candidate (a band-crossing fit swap) must leave the gate intact. An
  // `INSERT_CHILD`/`CREATE_NODE` is never the downgrade: a `META::RESYNC` replays
  // the whole tree and the SSR gate must SURVIVE it (the CSS band keeps showing the
  // width-correct candidate).
  if (op.command === CMD_REMOVE_CHILD || op.command === CMD_DELETE_NODE) {
    const slot = nearestGatedFitSlot(op, r);
    if (slot) {
      touchedFitGates.add(slot);
    }
  }
  switch (op.command) {
    case CMD_CREATE_NODE: {
      // Hydration-aware: an id already present in the registry is the SSR-hydrated
      // element — reuse it (a resync/full snapshot replays CREATE for every node
      // without clobbering the visible DOM). Only create a fresh shell when absent.
      let el = r.byId.get(op.a);
      if (!el) {
        el = createElement(op.b);
        if (el.nodeType === Node.ELEMENT_NODE) {
          (el as HTMLElement).setAttribute("data-pathland-id", String(op.a));
        }
        r.byId.set(op.a, el);
        if (rootAnchors.has(r) && !rootCandidates.has(r) && !el.parentNode) {
          rootCandidates.set(r, el);
        }
      }
      if (el.nodeType === Node.ELEMENT_NODE) {
        componentByNode.set(el, op.b);
      }
      break;
    }
    case CMD_DELETE_NODE: {
      const el = r.byId.get(op.a);
      if (el) {
        const host = el as HTMLElement;
        // `DELETE_NODE` covers the whole subtree: every descendant's registry
        // entry must die too, or a later op could reuse a still-registered
        // (detached) element and double-parent it (HierarchyRequestError).
        purgeSubtreeRegistry(host, r);
        if (host.parentNode) {
          host.parentNode.removeChild(host);
        }
      }
      r.byId.delete(op.a);
      break;
    }
    case CMD_INSERT_CHILD: {
      const child = r.byId.get(op.b);
      const parentNode = r.byId.get(op.a);
      if (!child || !parentNode) {
        break;
      }
      let parent: Node = parentNode;
      // A `VIDEO` surface gaining custom control children morphs its bare
      // `<video>` into a `.pathland-media` wrapper (the Rust SSR emits the same
      // structure); the children then attach to the wrapper.
      const comp = componentByNode.get(parentNode);
      if (comp === COMPONENT_VIDEO
          && parentNode instanceof HTMLElement && parentNode.matches("video")) {
        parent = mediaToWrapper(parentNode, r);
      }
      const container = childrenContainer(parent);
      // Hydration/idempotent-replay guard: skip when the child is already there
      // (the SSR DOM already holds the initial tree; a resync replays it), or
      // when a duplicate of the node already exists by id (drift protection —
      // never render a second copy the app did not emit).
      if (container && !container.contains(child)
          && !(child instanceof Element && container instanceof Element
            && container.querySelector(`[data-pathland-id="${op.b}"]`))) {
        let placed = placedChild(parent, child);
        if (comp === COMPONENT_PICKER && child instanceof HTMLElement) {
          // Picker children are option labels → materialize native `<option>`s.
          placed = pickerOption(child);
          r.byId.set(op.b, placed);
          componentByNode.set(placed, COMPONENT_TEXT);
        }
        insertAt(container, placed, op.c);
        if (comp === COMPONENT_PICKER) {
          renumberPickerOptions(container);
        }
        maybeAnimateInsert(parent, placed);
      }
      break;
    }
    case CMD_REMOVE_CHILD: {
      const child = r.byId.get(op.b);
      if (child && child.parentNode) {
        child.parentNode.removeChild(child);
      }
      break;
    }
    case CMD_MOVE_CHILD: {
      const child = r.byId.get(op.b);
      if (!child) {
        break;
      }
      const parent = r.byId.get(op.a);
      if (parent) {
        const container = childrenContainer(parent);
        if (container) {
          // Detach the child (and its now-empty ZStack wrapper, if any) so the
          // wrapper-count stays in sync with the Rust SSR structure.
          const oldParent = child.parentNode;
          child.parentNode?.removeChild(child);
          if (
            oldParent instanceof HTMLElement &&
            oldParent !== container &&
            oldParent.childElementCount === 0 &&
            oldParent.style.position === "absolute"
          ) {
            oldParent.remove();
          }
          let placed = placedChild(parent, child);
          if (componentByNode.get(parent) === COMPONENT_PICKER && child instanceof HTMLElement) {
            placed = pickerOption(child);
            r.byId.set(op.b, placed);
            componentByNode.set(placed, COMPONENT_TEXT);
          }
          insertAt(container, placed, op.c);
          if (componentByNode.get(parent) === COMPONENT_PICKER) {
            renumberPickerOptions(container);
          }
        }
      }
      break;
    }
    default:
      break;
  }
}

function insertAt(container: Node, child: Node, index: number): void {
  // Inserting a node into itself or its own subtree yields an incorrect node
  // tree — the child is effectively already positioned; skip (never throw).
  if (child === container || container.contains(child)) {
    return;
  }
  // The protocol's INSERT/MOVE index counts ELEMENT children. Debug-comment
  // nodes (`<!-- #id … -->`, `pathland.debug-html=true`) are sibling children
  // in the SSR-hydrated DOM, so counting them in `visible` shifts every index
  // and e.g. would insert a trailing sidebar BEFORE the main area. Count
  // elements only; the injected nav-back button is excluded by class.
  const visible = Array.from(container.childNodes).filter(
    (n) =>
      n.nodeType === Node.ELEMENT_NODE &&
      !(n instanceof HTMLElement && n.classList.contains(NAV_BACK_CLASS)),
  );
  const target = visible[index];
  detachIfWrongParent(container, child);
  if (target) {
    if (target === child || target.contains(child)) {
      // Would yield an incorrect node tree (inserting a node before itself or a
      // descendant) — the child is already positioned; nothing to do.
      return;
    }
    container.insertBefore(child, target);
  } else {
    container.appendChild(child);
  }
}

// --- renderer-provided navigation chrome (spec DSL.md §4.5) ---
// A `PlatformDefault` nav slot at depth > 1 gets a default back button drawn by
// the DOM renderer (the web has no native navigation container). The button is
// a tracked child of the slot that the reconcile ignores (see `insertAt`), so
// TREE deltas never displace it. `Custom` chrome slots never get one.

/** The injected default back button's class (excluded from child indexing). */
export const NAV_BACK_CLASS = "pathland-nav-back";

/** Whether an element is a nav slot (carries a `data-pathland-route`). */
function isNavSlot(el: HTMLElement): boolean {
  return el.hasAttribute("data-pathland-route");
}

/** The slot's chrome mode: `true` when the developer owns all nav UI. */
function isCustomChrome(el: HTMLElement): boolean {
  return el.getAttribute("data-pathland-nav-chrome") === "custom";
}

/** The slot's current depth (defaults to 1 = root destination). */
function slotDepth(el: HTMLElement): number {
  return Math.max(1, Number(el.getAttribute("data-pathland-depth") ?? "1") || 1);
}

/** The injected back button inside a slot, if present. */
function injectedBackButton(el: HTMLElement): HTMLButtonElement | null {
  return el.querySelector<HTMLButtonElement>(`.${NAV_BACK_CLASS}`);
}

/**
 * Reconcile the renderer's default back button for a nav slot: shown for a
 * `PlatformDefault` slot at depth > 1, removed for `Custom` chrome or depth 1.
 * Called from `SET_PROPERTY` (depth/chrome changes) and once at hydrate.
 */
export function updateNavBackButton(el: HTMLElement, r: DomRenderer): void {
  if (!isNavSlot(el) || isCustomChrome(el) || slotDepth(el) <= 1) {
    injectedBackButton(el)?.remove();
    return;
  }
  let back = injectedBackButton(el);
  if (!back) {
    back = document.createElement("button");
    back.type = "button";
    back.className = NAV_BACK_CLASS;
    back.setAttribute("aria-label", "Back");
    back.textContent = "‹ Back";
    back.addEventListener("click", () => r.onNavigateBack?.());
    el.insertBefore(back, el.firstChild); // above the destination
  }
}

/** Reconcile the default back button for every nav slot in the tree (hydrate). */
export function updateNavBackButtons(r: DomRenderer): void {
  for (const node of r.byId.values()) {
    if (node instanceof HTMLElement && isNavSlot(node)) {
      updateNavBackButton(node, r);
    }
  }
}

// --- swap transitions (spec DSL.md §4.5 / MODIFIERS.md TRANSITION) ---
// When a child is inserted into a slot carrying a `data-pathland-transition` hint,
// the DOM client animates the new subtree in (fade/slide/scale). This is a pure
// renderer-side animation of its own output cache — never app state.

const TRANSITION_KEYFRAMES: Record<string, string> = {
  platform: "@keyframes pl-platform { from { opacity: 0; } to { opacity: 1; } }",
  fade: "@keyframes pl-fade { from { opacity: 0; } to { opacity: 1; } }",
  slide:
    "@keyframes pl-slide { from { opacity: 0; transform: translateX(16px); } to { opacity: 1; transform: none; } }",
  scale:
    "@keyframes pl-scale { from { opacity: 0; transform: scale(0.96); } to { opacity: 1; transform: none; } }",
};

let transitionsInjected = false;

function ensureTransitionStyles(): void {
  if (transitionsInjected || typeof document === "undefined") {
    return;
  }
  transitionsInjected = true;
  const style = document.createElement("style");
  style.setAttribute("data-pathland-transitions", "");
  style.textContent = Object.values(TRANSITION_KEYFRAMES).join("\n");
  document.head.appendChild(style);
}

function maybeAnimateInsert(parent: Node, child: Node): void {
  if (!(parent instanceof HTMLElement) || !(child instanceof HTMLElement)) {
    return;
  }
  const name = parent.getAttribute("data-pathland-transition");
  if (!name) {
    return;
  }
  ensureTransitionStyles();
  const key = TRANSITION_KEYFRAMES[name] ? name : "platform";
  child.style.animation = `pl-${key} 180ms ease-out`;
  child.addEventListener("animationend", () => {
    child.style.animation = "";
  }, { once: true });
}

/** Resolve an element's role shell kind: from the component when known (fresh
 *  nodes), else from its tag (SSR-hydrated nodes have no component). */
function shellKind(el: HTMLElement): "generic" | "native" | "other" {
  const comp = componentByNode.get(el);
  if (comp !== undefined) {
    if (GENERIC_COMPONENTS.includes(comp)) {
      return "generic";
    }
    if (NATIVE_ROLE_COMPONENTS.includes(comp)) {
      return "native";
    }
    return "other";
  }
  const t = el.tagName.toLowerCase();
  if (t === "div" || t === "span") {
    return el.classList.contains("pathland-menu") || el.classList.contains("pathland-stepper")
      ? "other"
      : "generic";
  }
  if (
    t === "button" ||
    t === "input" ||
    t === "label" ||
    t === "select" ||
    t === "textarea" ||
    t === "progress" ||
    t === "img"
  ) {
    return "native";
  }
  return "other";
}

/** Replace an element with one of a different tag (a semantic role retag),
 *  preserving attributes, children, and the registry entry. */
function morphRole(el: HTMLElement, tag: string, r: DomRenderer): HTMLElement {
  const fresh = document.createElement(tag);
  for (const attr of Array.from(el.attributes)) {
    fresh.setAttribute(attr.name, attr.value);
  }
  while (el.firstChild) {
    fresh.appendChild(el.firstChild);
  }
  if (el.parentNode) {
    el.parentNode.replaceChild(fresh, el);
  }
  const id = Number(el.getAttribute("data-pathland-id"));
  if (id) {
    r.byId.set(id, fresh);
  }
  const comp = componentByNode.get(el);
  if (comp !== undefined) {
    componentByNode.set(fresh, comp);
  }
  const role = roleByNode.get(el);
  if (role !== undefined) {
    roleByNode.set(fresh, role);
  }
  copyTypography(el, fresh);
  return fresh;
}

/** Resolve and apply the semantic tag + ARIA role for an element from its
 *  current `ROLE` / `TEXT_STYLE` state (a heading `TEXT_STYLE` always wins).
 *  Retags a generic shell in place when the effective tag differs. */
function applySemantic(el: HTMLElement, r: DomRenderer): void {
  const kind = shellKind(el);
  const role = roleByNode.get(el) ?? 0;
  const style = textStyleByNode.get(el);
  const tag = textTag(kind, role, style ?? null);
  let current = el;
  if (tag && current.tagName.toLowerCase() !== tag) {
    current = morphRole(current, tag, r);
  }
  const aria = ariaRole(kind, role);
  if (aria) {
    current.setAttribute("role", aria);
  } else {
    current.removeAttribute("role");
  }
}

function applyStyle(op: Opcode, strings: Uint8Array, r: DomRenderer): void {
  if (op.command === CMD_SET_DESIGN_TOKEN) {
    applyDesignToken(op, strings, (r.tokenSink ??= createTokenSink()));
    return;
  }
  const node = r.byId.get(op.a);
  if (!node || node.nodeType !== Node.ELEMENT_NODE) {
    return;
  }
  const el = node as HTMLElement;
  switch (op.command) {
    case CMD_SET_TEXT:
      if (el.classList.contains("pathland-rich-text")) {
        el.classList.remove("pathland-rich-text");
      }
      setNodeText(el, readString(strings, op.b));
      break;
    case CMD_SET_ATTRIBUTED_TEXT:
      applyAttributedText(el, readAttributed(strings, op.b));
      break;
    case CMD_SET_DATE: {
      const input = el.matches("input[type=date],input[type=time],input[type=datetime-local]")
        ? (el as HTMLInputElement)
        : el.querySelector<HTMLInputElement>("input[type=date],input[type=time],input[type=datetime-local]");
      if (input) {
        if (input.type === "time") {
          input.value = millisToTime(op.c);
        } else if (input.type === "datetime-local") {
          const date = daysToIso(op.b);
          const time = millisToTime(op.c);
          input.value = date ? `${date}T${time}` : time;
        } else {
          input.value = daysToIso(op.b);
        }
      }
      break;
    }
    case CMD_SET_PROPERTY: {
      const propId = op.b & 0xffff;
      const valueType = (op.b >>> 16) & 0xff;
      if (valueType === VAL_STRING) {
        const text = readString(strings, op.c);
        if (propId === PROP_ROUTE) {
          el.setAttribute("data-pathland-route", text);
          r.onRoute?.(text); // host mirrors the URL (history.pushState)
        } else {
          applyStringProperty(el, propId, text);
          if (propId === PROP_MEDIA_SOURCE) {
            // A controller's resource: wire its playback element + listeners
            // (spec/MEDIA.md) and resume playback if the app was playing (a src
            // change pauses the element). A controller is non-visual — it never
            // renders native controls.
            ensureMediaElement(el, propId);
            applyStringProperty(el, propId, text);
            setupMediaElement(el, r);
            resumeIfPlaying(el);
            // The controller is the source of truth for its surfaces: mirror the
            // new resource to every bound `VIDEO` surface. They may have been
            // emitted *before* the controller (or the controller's source may
            // arrive late), so mirroring cannot depend on emission order.
            const controllerMedia = mediaElementOf(el);
            if (controllerMedia) {
              mirrorToSurfaces(Number(el.getAttribute("data-pathland-id")), controllerMedia);
            }
          }
        }
      } else if (valueType === VAL_DESIGN_TOKEN) {
        applyTokenRefProperty(el, propId, readString(strings, op.c));
      } else if (valueType === VAL_LIST) {
        applyFitQuery(el, r, readList(strings, op.c));
      } else if (componentByNode.get(el) === COMPONENT_PROGRESS_VIEW
              && (propId === PROP_IS_INDETERMINATE || propId === PROP_PROGRESS)) {
        applyProgress(el, r, propId, valueType, op.c);
      } else if (propId === PROP_ROLE) {
        // Semantic role → native element where one exists (generated role-spec):
        // a generic shell is retagged to its semantic element; the ARIA `role`
        // attribute is set only when the element does not already convey it.
        roleByNode.set(el, Math.round(f32FromBits(op.c)) & 0xff);
        applySemantic(el, r);
      } else if (propId === PROP_TEXT_STYLE) {
        // A heading `TEXT_STYLE` (LargeTitle…Headline) makes a TEXT a heading
        // (`<h1>`–`<h5>`) — always, even without `ROLE_HEADER`; raw font
        // modifiers never imply a heading. Absence is "no style" (the enum has
        // no NONE — LARGE_TITLE is code 0, a real heading style). The style also
        // sets its default size/weight, unless an explicit FONT_SIZE/FONT_WEIGHT
        // override was applied (raw modifiers layer on top).
        applyTextStyle(el, Math.round(f32FromBits(op.c)) & 0xff);
        applySemantic(el, r);
      } else if (propId === PROP_NAV_DEPTH) {
        // Back-stack depth on a nav slot → the renderer's default back button.
        el.setAttribute("data-pathland-depth", String(op.c));
        updateNavBackButton(el, r);
      } else if (propId === PROP_NAV_CHROME) {
        // Chrome mode: PlatformDefault=0 / Custom=1 (F32 enum code).
        const custom = Math.round(f32FromBits(op.c)) === 1;
        if (custom) {
          el.setAttribute("data-pathland-nav-chrome", "custom");
        } else {
          el.removeAttribute("data-pathland-nav-chrome");
        }
        updateNavBackButton(el, r);
      } else if (propId === PROP_SCROLL_AXIS) {
        const horizontal = Math.round(f32FromBits(op.c)) === 1;
        el.setAttribute("data-pathland-scroll-axis", horizontal ? "horizontal" : "vertical");
      } else if (propId === PROP_PLAYBACK_STATE || propId === PROP_MEDIA_POSITION
              || propId === PROP_MEDIA_VOLUME || propId === PROP_MEDIA_MUTED
              || propId === PROP_MEDIA_LOOP || propId === PROP_MEDIA_RATE) {
        applyMediaProperty(el, r, propId, valueType, op.c);
      } else if (propId === PROP_MEDIA_CONTROLLER_ID) {
        // A `VIDEO` surface binds to its controller (spec/MEDIA.md).
        bindVideoSurface(el, r, op.c);
      } else {
        applyNumericProperty(el, propId, valueType, op.c);
      }
      break;
    }
    default:
      break;
  }
}

/** A safe navigational URL for an attributed-text link (`javascript:` etc. rejected). */
function safeHref(raw: string): string | null {
  const value = raw.trim();
  if (!value) {
    return null;
  }
  try {
    const url = new URL(value, document.baseURI);
    switch (url.protocol) {
      case "http:":
      case "https:":
      case "mailto:":
      case "tel:":
        return value;
      default:
        return null;
    }
  } catch {
    return null;
  }
}

/** A safe resource URL for an image/media source (`javascript:`/`data:text` rejected). */
function safeSrc(raw: string): string | null {
  const value = raw.trim();
  if (!value) {
    return "";
  }
  try {
    const url = new URL(value, document.baseURI);
    switch (url.protocol) {
      case "http:":
      case "https:":
      case "blob:":
        return value;
      case "data:":
        return /^data:(?:image|audio|video)\//i.test(value) ? value : null;
      default:
        return null;
    }
  } catch {
    return null;
  }
}

/** Apply a `SET_ATTRIBUTED_TEXT` payload to a TEXT element. */
function applyAttributedText(el: HTMLElement, value: AttributedText): void {
  const doc = el.ownerDocument;
  const container = el.querySelector<HTMLElement>(".pathland-text") ?? el;
  el.classList.add("pathland-rich-text");
  const nodes: Node[] = [];
  for (const segment of attributedSegments(value)) {
    const text = new TextDecoder().decode(value.textBytes.subarray(segment.start, segment.end));
    const css = runCss(segment.attributes);
    const href = segment.link ? safeHref(segment.link) : null;
    if (!css && !href) {
      nodes.push(doc.createTextNode(text));
      continue;
    }
    const node = doc.createElement(href ? "a" : "span");
    if (href) {
      node.setAttribute("href", href);
    }
    if (css) {
      node.setAttribute("style", css);
    }
    node.textContent = text;
    nodes.push(node);
  }
  container.replaceChildren(...nodes);
}

/** The v1 run attributes as inline CSS. */
function runCss(attributes: TextRunAttribute[]): string {
  let css = "";
  let underline = false;
  let strikethrough = false;
  for (const attr of attributes) {
    switch (attr.property) {
      case PROP_FONT_SIZE: {
        const size = f32FromBits(attr.value);
        if (size > 0) {
          css += `font-size:${size}px;`;
        }
        break;
      }
      case PROP_FONT_WEIGHT: {
        const weight = f32FromBits(attr.value);
        if (weight > 0) {
          css += `font-weight:${weight};`;
        }
        break;
      }
      case PROP_COLOR:
        css += `color:${argbToRgba(attr.value)};`;
        break;
      case PROP_FONT_STYLE:
        if (f32FromBits(attr.value) === 1) {
          css += "font-style:italic;";
        }
        break;
      case PROP_FONT_DESIGN: {
        const code = Math.round(f32FromBits(attr.value));
        const family =
          code === 1 ? "Georgia, 'Times New Roman', serif"
          : code === 2 ? "ui-rounded, system-ui, sans-serif"
          : code === 3 ? "ui-monospace, monospace"
          : "inherit";
        css += `font-family:${family};`;
        break;
      }
      case PROP_UNDERLINE:
        underline ||= attr.valueType === VAL_U8 ? attr.value !== 0 : f32FromBits(attr.value) !== 0;
        break;
      case PROP_STRIKETHROUGH:
        strikethrough ||= attr.valueType === VAL_U8 ? attr.value !== 0 : f32FromBits(attr.value) !== 0;
        break;
      default:
        break;
    }
  }
  if (underline || strikethrough) {
    css += `text-decoration:${[underline ? "underline" : "", strikethrough ? "line-through" : ""]
      .filter(Boolean)
      .join(" ")};`;
  }
  return css;
}

/** Set a node's text, honoring text fields/editors and label spans (SSR structure). */
export function setNodeText(el: HTMLElement, text: string): void {
  // A rich-text node owns its inner spans; a plain TEXT property update
  // must not wipe them (an explicit SET_TEXT clears the marker instead).
  if (el.classList.contains("pathland-rich-text")) {
    return;
  }
  const input = el.querySelector("input[type=text],input[type=password]");
  if (input instanceof HTMLInputElement) {
    input.value = text;
    return;
  }
  const textarea = el.querySelector("textarea");
  if (textarea instanceof HTMLTextAreaElement) {
    textarea.value = text;
    return;
  }
  const trigger = el.querySelector(".pathland-menu-trigger");
  if (trigger) {
    trigger.textContent = text;
    return;
  }
  const span = el.querySelector(".pathland-text");
  if (span) {
    span.textContent = text;
    return;
  }
  // Only a leaf (no element children) falls through to textContent: re-applying a
  // composite's LABEL/TEXT property must never wipe its children (SSR renders no
  // label on composites — a composite's children are its body).
  if (el.childElementCount === 0) {
    el.textContent = text;
  }
}

/** Set an icon's accessibility: a `LABEL` makes it presentable
 *  (`role="img"` + `aria-label`); without one it is decorative (`aria-hidden`). */
function syncIconAria(el: Element, label?: string): void {
  if (label) {
    el.setAttribute("role", "img");
    el.setAttribute("aria-label", label);
    el.removeAttribute("aria-hidden");
    el.removeAttribute("focusable");
  } else {
    el.removeAttribute("role");
    el.removeAttribute("aria-label");
    el.setAttribute("aria-hidden", "true");
    el.setAttribute("focusable", "false");
  }
}

function applyStringProperty(el: HTMLElement, propId: number, text: string): void {
  switch (propId) {
    case PROP_TEXT:
    case PROP_LABEL: {
      // A LABEL is the element's accessible name; only the element ITSELF is
      // the icon (a descendant icon is the composite's child and stays
      // decorative — mirrors the Rust SSR renderer). A media element uses `alt`.
      // Properties can arrive BEFORE a composite's children are emitted (e.g. a
      // ViewThatFits candidate swap), so a LABEL must never fall through to
      // writing visible text onto an empty container.
      const icon = el.matches("svg.pathland-icon") ? el : null;
      const media = el.matches("img,audio,video") ? el : null;
      if (media) {
        media.setAttribute("alt", text);
      } else if (icon) {
        syncIconAria(icon, text);
      } else if (propId === PROP_LABEL) {
        // A slider names its inner input; a text field's `.pathland-label` span
        // is its visible caption; every other element carries `aria-label`.
        if (el.classList.contains("pathland-slider")) {
          const input = el.querySelector("input");
          if (input) {
            if (text) {
              input.setAttribute("aria-label", text);
            } else {
              input.removeAttribute("aria-label");
            }
          }
        } else {
          const span = el.querySelector(".pathland-label");
          if (span) {
            span.textContent = text;
          } else if (text) {
            el.setAttribute("aria-label", text);
          } else {
            el.removeAttribute("aria-label");
          }
        }
      } else {
        // TEXT is visible text (a label span / leaf, or a control's value).
        const span = el.querySelector(".pathland-label");
        if (span) {
          span.textContent = text;
        } else if (!el.querySelector("button,input,select,textarea,[role=button]")) {
          setNodeText(el, text);
        }
      }
      break;
    }
    case PROP_ICON_NAME: {
      // A semantic icon: swap the filled inner markup for the canonical name.
      // The glyph comes from an embedded sibling / the memo cache / a lazy
      // fetch of the renderer-owned `/_pathland/icons/<name>.svg` (icons.ts).
      const svg = el.matches("svg.pathland-icon")
        ? el
        : el.querySelector("svg.pathland-icon");
      if (svg) {
        setIcon(svg, text);
      }
      break;
    }
    case PROP_PROMPT: {
      const input = el.querySelector("input[type=text]");
      if (input instanceof HTMLInputElement) {
        input.placeholder = text;
      }
      break;
    }
    case PROP_IMAGE_SOURCE: {
      const img = el.matches("img") ? el : el.querySelector("img");
      const src = safeSrc(text);
      if (img instanceof HTMLImageElement && src !== null) {
        img.src = src;
      }
      break;
    }
    case PROP_MEDIA_SOURCE: {
      // A controller's resource: the playback element it owns (itself when the
      // node adopted a media element, else an inner one).
      const media = mediaElementOf(el);
      const src = safeSrc(text);
      if (media && src !== null) {
        media.src = src;
      }
      break;
    }
    case PROP_FONT_FAMILY: {
      el.style.fontFamily = text;
      break;
    }
    case PROP_GRID_TRACKS: {
      // A grid's per-track spec (spec §grid model): `flex`/`fixed:<pts>`/
      // `adaptive:<pts>` comma-separated → the CSS track template; takes
      // precedence over the count (the DSL emits one or the other).
      const comp = componentByNode.get(el);
      const isH = comp === COMPONENT_LAZY_HGRID;
      const tracks = text.split(",").map((t) => t.trim());
      const css = tracks
        .map((t) => {
          if (t.startsWith("fixed:")) return `${t.slice("fixed:".length)}px`;
          if (t.startsWith("adaptive:")) return `minmax(${t.slice("adaptive:".length)}px,1fr)`;
          return "1fr";
        })
        .join(" ");
      if (isH) {
        el.style.gridTemplateRows = css;
      } else {
        el.style.gridTemplateColumns = css;
      }
      break;
    }
    default:
      break;
  }
}

function applyNumericProperty(el: HTMLElement, propId: number, valueType: number, bits: number): void {
  switch (propId) {
    case PROP_SELECTED: {
      const input = el.querySelector<HTMLInputElement>("input[type=checkbox]");
      if (input) {
        const on = (valueType === 0x01 ? bits & 0xff : bits) !== 0;
        input.checked = on;
        // Button-style toggles are rendered with `role=checkbox` + `aria-pressed`
        // (the Rust SSR renderer's TOGGLE_STYLE=Button); switch/checkbox styles
        // carry only the native `checked` state.
        if (input.getAttribute("role") === "checkbox") {
          input.setAttribute("aria-pressed", on ? "true" : "false");
        }
      }
      break;
    }
    case PROP_VALUE: {
      const range = el.querySelector<HTMLInputElement>("input[type=range]");
      // In-flight interaction (spec EVENTS.md): while the user is dragging the
      // slider, its thumb is user-authoritative — a server echo of VALUE must
      // not fight the pointer (flicker).
      if (range && !isRangeInFlight(range)) {
        range.value = String(f32FromBits(bits));
      }
      if (range) {
        updateRangeFill(range);
      }
      const stepText = el.querySelector(".pathland-stepper span");
      if (stepText) {
        stepText.textContent = String(Math.round(f32FromBits(bits) * 100) / 100);
      }
      const gauge = el.matches(".pathland-gauge")
        ? el
        : el.querySelector<HTMLElement>(".pathland-gauge");
      if (gauge) {
        const max = Number(gauge.dataset.max ?? 1);
        const min = Number(gauge.dataset.min ?? 0);
        const span = max - min;
        const pct = span <= 0 ? 0 : ((f32FromBits(bits) - min) / span) * 100;
        const bar = gauge.firstElementChild;
        if (bar instanceof HTMLElement) {
          bar.style.width = pct + "%";
        }
      }
      break;
    }
    case PROP_SELECTION: {
      const select = el.matches("select")
        ? (el as HTMLSelectElement)
        : el.querySelector<HTMLSelectElement>("select");
      if (select) {
        // Index-based, matching the SSR `<option value="{index}">` scheme.
        select.selectedIndex = bits;
      }
      break;
    }
    case PROP_COLOR_VALUE: {
      const input = el.matches("input[type=color]")
        ? el
        : el.querySelector<HTMLInputElement>("input[type=color]");
      if (input instanceof HTMLInputElement) {
        input.value = argbToHex(bits);
      }
      break;
    }
    case PROP_BINDING_ID: {
      el.dataset.bindingId = String(bits >>> 0);
      break;
    }
    case PROP_COLOR: {
      // A COLOR / SHAPE node's COLOR property is its fill: it renders as a
      // background (the generic handler below sets the text color, which the
      // Rust SSR renderer also emits alongside the fill).
      const comp = componentByNode.get(el);
      if (comp === COMPONENT_COLOR || comp === COMPONENT_SHAPE) {
        el.style.backgroundColor = argbToRgba(bits);
      }
      applyProperty(el, propId, valueType, bits);
      break;
    }
    case PROP_ENABLED:
      applyEnabled(el, bits);
      break;
    case PROP_ALIGNMENT: {
      // ZStack/grids position on BOTH axes with a 2D code (spec §grid model /
      // §ZStack); stacks/others use the single-axis cross `align-items` token.
      const comp = componentByNode.get(el);
      if (isGridComponent(comp) || comp === COMPONENT_ZSTACK) {
        const code = valueType === VAL_ENUM ? bits & 0xff : Math.round(f32FromBits(bits));
        el.style.justifyItems = alignHCss(code);
        el.style.alignItems = alignVCss(code);
      } else {
        applyProperty(el, propId, valueType, bits);
      }
      break;
    }
    case PROP_GRID_COLUMNS: {
      // A grid's column count (the fixed track of vertical grids): a positive
      // count mirrors into `grid-template-columns` and NEVER into a pixel width
      // (spec §grid model); FILL/absent = auto-fit (no template).
      const comp = componentByNode.get(el);
      const n = f32FromBits(bits);
      if (comp !== COMPONENT_LAZY_HGRID && isGridComponent(comp)) {
        el.style.gridTemplateColumns = n > 0 ? `repeat(${Math.round(n)},minmax(0,1fr))` : "";
      }
      break;
    }
    case PROP_GRID_ROWS: {
      // A grid's row count (the `LAZY_HGRID` fixed track): a positive count
      // mirrors into `grid-template-rows`; FILL/absent = auto-fit.
      const comp = componentByNode.get(el);
      const n = f32FromBits(bits);
      if ((comp === COMPONENT_GRID || comp === COMPONENT_LAZY_HGRID) && isGridComponent(comp)) {
        el.style.gridTemplateRows = n > 0 ? `repeat(${Math.round(n)},minmax(0,1fr))` : "";
      }
      break;
    }
    default:
      applyProperty(el, propId, valueType, bits);
      break;
  }
}

/** Whether `comp` is a grid container (GRID / lazy grids). */
function isGridComponent(comp: number | undefined): boolean {
  return comp === COMPONENT_GRID || comp === COMPONENT_LAZY_VGRID || comp === COMPONENT_LAZY_HGRID;
}

/**
 * A ProgressView's indicator properties: morphs the element between the
 * determinate `<progress>` and the indeterminate `pathland-spinner` div (the
 * Rust renderer's SSR shapes) and applies the determinate value. Mirrors the
 * Rust indeterminate rule: `IS_INDETERMINATE != 0 || PROGRESS < 0`.
 */
function applyProgress(el: HTMLElement, r: DomRenderer, propId: number, valueType: number, bits: number): void {
  const on = valueType === VAL_U8 ? bits & 0xff : bits;
  const indeterminate = propId === PROP_IS_INDETERMINATE ? on !== 0 : f32FromBits(bits) < 0;
  const el2 = morphProgress(el, r, indeterminate);
  if (propId === PROP_PROGRESS && el2 instanceof HTMLProgressElement) {
    const value = Math.min(1, Math.max(0, f32FromBits(bits)));
    el2.value = value;
    el2.max = 1;
  }
}

/** Replace a ProgressView element between its two shapes, preserving attributes and the byId entry. */
function morphProgress(el: HTMLElement, r: DomRenderer, wantSpinner: boolean): HTMLElement {
  const isSpinner = el.classList.contains("pathland-spinner");
  if (wantSpinner === isSpinner) {
    return el;
  }
  const fresh = wantSpinner
    ? (() => {
        const s = document.createElement("div");
        s.className = "pathland-spinner";
        return s;
      })()
    : (() => {
        const p = document.createElement("progress");
        p.max = 1;
        return p;
      })();
  for (const attr of Array.from(el.attributes)) {
    // The shape owns its class (`pathland-spinner` / `pathland-progress`);
    // copying the old class would overwrite the fresh shell. A spinner is a
    // plain div — it carries no `max`/`value` (mirroring the Rust SSR markup).
    if (attr.name === "class") {
      continue;
    }
    if (wantSpinner && (attr.name === "max" || attr.name === "value")) {
      continue;
    }
    fresh.setAttribute(attr.name, attr.value);
  }
  fresh.className = wantSpinner ? "pathland-spinner" : "pathland-progress";
  if (el.parentNode) {
    el.parentNode.replaceChild(fresh, el);
  }
  const id = Number(el.getAttribute("data-pathland-id"));
  if (id) {
    r.byId.set(id, fresh);
  }
  componentByNode.set(fresh, COMPONENT_PROGRESS_VIEW);
  return fresh;
}

// --- media (app-driven MEDIA_CONTROLLER + VIDEO) ---

/** Per-element media state: echo suppression windows + the last app-requested
 *  playing state (so a source change can resume playback). */
const mediaState = new WeakMap<HTMLMediaElement, {
  suppressUntil: number;
  suppressTimeUntil: number;
  playing: boolean;
  lastReported: number;
  lastReportedVolume: number;
  reportTimer: number;
  /** The element has been unlocked inside a trusted user gesture (autoplay
   *  policy): an unmuted `play()` is now accepted. */
  unlocked: boolean;
}>();

/** A `play()` the browser refused for lack of user activation (autoplay policy):
 *  replayed on the next trusted gesture (`retryPendingPlay`, driven by the DOM
 *  client's own gesture listeners). */
let pendingPlay: HTMLMediaElement | null = null;

/**
 * Start (or resume) a media element, wiring the autoplay-policy outcome.
 *
 * The play/pause action is a **server round-trip**: the click sends a pointer
 * event, the app toggles its state, and the `PLAYBACK_STATE` delta comes back
 * over the WebSocket — by which point the click's transient user activation has
 * expired. A browser therefore rejects the unmuted `play()` with
 * `NotAllowedError` (spec/EVENTS.md Media). That is not a failure: the element
 * is marked **pending** and replayed inside the next trusted gesture (where the
 * browser accepts it), so playback starts without the app re-emitting anything.
 * Any *other* rejection is logged — a media failure must never be silent.
 */
export function playMedia(media: HTMLMediaElement): void {
  const p = media.play();
  if (!p || typeof p.then !== "function") {
    return;
  }
  p.then(
    () => {
      if (pendingPlay === media) {
        pendingPlay = null;
      }
    },
    (err: unknown) => {
      const name = err instanceof Error ? err.name : String(err);
      if (name === "NotAllowedError") {
        pendingPlay = media;
        log.debug("media", "play() blocked by the autoplay policy — retrying on the next gesture");
      } else {
        log.warn("media", "play() rejected", name);
      }
    },
  );
}

/** Replay a `play()` the autoplay policy blocked, within a trusted gesture
 *  (`event.isTrusted`) — the one context a browser accepts an unmuted `play()`.
 *  Safe to call on every gesture. */
export function retryPendingPlay(): void {
  const media = pendingPlay;
  if (media) {
    pendingPlay = null;
    playMedia(media);
  }
}

/** The playback element(s) a controller owns, hydrated from the SSR HTML. */
function playbackElements(): HTMLMediaElement[] {
  const out: HTMLMediaElement[] = [];
  for (const el of document.querySelectorAll<HTMLElement>("[data-pathland-media]")) {
    const media = el instanceof HTMLMediaElement
      ? el
      : el.querySelector<HTMLMediaElement>("audio,video");
    if (media) {
      out.push(media);
    }
  }
  return out;
}

/**
 * One-time audio unlock, called from inside a **trusted user gesture**.
 *
 * Autoplay policy only accepts an unmuted `play()` within a real gesture, and the
 * app-driven play arrives after a server round-trip — so the element must be
 * unlocked up front. Play it **muted** (always permitted) and pause, restoring
 * the mute state: an inaudible play that earns the element permission, after
 * which the server-driven `play()` is accepted. Idempotent and cheap, so it can
 * run on every gesture until each element is unlocked (a not-yet-loaded element
 * is simply retried on the next one). Elements the app already wants playing are
 * left alone.
 */
export function unlockMedia(): void {
  const seen = new Set<HTMLMediaElement>();
  for (const media of playbackElements()) {
    if (seen.has(media)) {
      continue;
    }
    seen.add(media);
    const state = mediaState.get(media);
    if (!state || state.unlocked || state.playing || !media.paused) {
      continue;
    }
    if (!media.currentSrc && !media.getAttribute("src")) {
      continue; // nothing to load yet — try again on the next gesture
    }
    const wasMuted = media.muted;
    media.muted = true;
    const p = media.play();
    // `muted` must stay true until playback actually starts (the browser
    // re-evaluates the element when the media pipeline begins): unmuting in the
    // same tick turns the muted-autoplay into an *unmuted* one and the browser
    // rejects it. So restore the mute only once `play()` settles.
    const restore = () => {
      media.muted = wasMuted;
    };
    if (p && typeof p.then === "function") {
      p.then(
        () => {
          state.unlocked = true;
          // Only park it if the app has not meanwhile asked it to play.
          if (!mediaState.get(media)?.playing) {
            media.pause();
          }
          restore();
        },
        (err: unknown) => {
          restore();
          const name = err instanceof Error ? err.name : String(err);
          // A not-yet-loaded element rejects here; the next gesture retries.
          log.debug("media", "unlock play() deferred", name);
        },
      );
    } else {
      state.unlocked = true;
      restore();
    }
  }
}

/** The media element of a node: the element itself when it IS the media, else the
 *  inner `<audio>`/`<video>` of a `.pathland-media` wrapper. */
function mediaElementOf(el: HTMLElement): HTMLMediaElement | null {
  return el.matches("audio,video")
    ? (el as HTMLMediaElement)
    : el.querySelector<HTMLMediaElement>("audio,video");
}

/** Ensure a media container holds an inner media element, creating it for a
 *  live-created node that lacks one yet. The controller's playback element is a
 *  `<video>` (it plays audio fine while hidden) so a `VIDEO` surface can host the
 *  same element for its video output (spec/MEDIA.md). */
function ensureMediaElement(el: HTMLElement, _propId: number): HTMLMediaElement | null {
  if (el.matches("audio,video")) {
    return el as HTMLMediaElement;
  }
  let media = el.querySelector<HTMLMediaElement>("audio,video");
  if (!media) {
    media = document.createElement("video");
    media.setAttribute("data-pathland-media", "");
    el.prepend(media);
  }
  return media;
}

/** The cadence for `MEDIA_TIME_UPDATED` reports — ~30/s (≈ every 33 ms of
 *  playback progress). The DOM client samples the element's position on this
 *  interval (the browser's `timeupdate` is only ~4 Hz), reporting whenever it
 *  advances; evens out to ~30 reports/s while playing (spec/EVENTS.md Media —
 *  parity with the GTK renderer's 30 Hz gate). Background tabs throttle timers
 *  to ≥1 s, so this is best-effort when not visible/focused. */
const TIME_UPDATE_MAX_INTERVAL_S = 1 / 30;
const TIME_UPDATE_SAMPLE_MS = 33;

/** Attach a media node's element once: wire the app-driven media element to the
 *  host's media-event sink (play/pause/time/ended/volume/duration,
 *  spec/EVENTS.md). Reports target the owning `MEDIA_CONTROLLER` id — for a
 *  `VIDEO` surface that adopted the controller's element, `reportId` overrides
 *  the element's own id so reports stay keyed to the controller (spec/MEDIA.md). */
export function setupMediaElement(el: HTMLElement, r: DomRenderer, reportId?: number): void {
  const media = mediaElementOf(el);
  if (!media || mediaState.has(media)) {
    return;
  }
  const state = { suppressUntil: 0, suppressTimeUntil: 0, playing: false, lastReported: 0, lastReportedVolume: -1, reportTimer: 0, unlocked: false };
  mediaState.set(media, state);
  // The report id is the owning `MEDIA_CONTROLLER` node. A controller's playback
  // element is a `<video data-pathland-media>` **child** of the controller node
  // (`<div data-pathland-id="…">`), so the element itself carries no id — fall
  // back to the nearest ancestor that does. (A `VIDEO` surface passes its
  // controller id explicitly via `reportId`.) Without this, reports go out as
  // `target=0`, which no media sink is keyed to, and progress never advances.
  const id = reportId ?? Number(
    el.getAttribute("data-pathland-id")
      ?? el.closest("[data-pathland-id]")?.getAttribute("data-pathland-id")
      ?? 0,
  );
  const send = r.onMediaEvent;
  if (!send) {
    return;
  }
  // Play/pause/volume are reported only when the media has NATIVE controls —
  // the only case a user drives them directly. App-driven custom-control media
  // (a hidden element under app controls) never echoes them: every such change
  // is app-initiated, so reporting it back would lock the player state.
  if (media.controls) {
    media.addEventListener("play", () => {
      if (performance.now() >= state.suppressUntil) {
        send(encodeMediaPlayStateChanged(id, true));
      }
    });
    media.addEventListener("pause", () => {
      if (performance.now() >= state.suppressUntil) {
        send(encodeMediaPlayStateChanged(id, false));
      }
    });
    media.addEventListener("volumechange", () => {
      if (performance.now() >= state.suppressUntil) {
        state.lastReportedVolume = media.volume;
        send(encodeMediaVolumeChanged(id, media.volume));
      }
    });
  }
  // Time + ended are always reported: the app displays progress and advances on
  // end. The DOM client SAMPLES the position every ~33 ms (the browser's native
  // `timeupdate` is only ~4 Hz), reporting whenever it advances a cadence step
  // (≈ 30 reports/s while playing; spec/EVENTS.md Media — parity with the GTK
  // renderer's 30 Hz gate). The sampler stops when removed (CMD_DELETE_NODE).
  state.reportTimer = window.setInterval(() => {
    if (!media.paused
        && performance.now() >= state.suppressTimeUntil
        && Math.abs(media.currentTime - state.lastReported) >= TIME_UPDATE_MAX_INTERVAL_S) {
      state.lastReported = media.currentTime;
      send(encodeMediaTimeUpdated(id, media.currentTime));
    }
  }, TIME_UPDATE_SAMPLE_MS);
  media.addEventListener("ended", () => {
    send(encodeMediaEnded(id));
  });
  // Duration becomes known after the resource loads — report it when it changes
  // (spec/EVENTS.md `MEDIA_DURATION_CHANGED`).
  media.addEventListener("durationchange", () => {
    if (Number.isFinite(media.duration) && media.duration > 0) {
      send(encodeMediaDurationChanged(id, media.duration));
    }
  });
}

/** Test-only: set a media element's last-reported position (the echo-guard
 *  basis for `MEDIA_POSITION` writes, spec/EVENTS.md Media). */
export function __setMediaLastReported(el: HTMLMediaElement, seconds: number): void {
  const state = mediaState.get(el);
  if (state) {
    state.lastReported = seconds;
  }
}

// --- ViewThatFits (FIT_QUERY → local fit → FIT_CHANGED only on transitions) ---

interface FitSlotState {
  thresholds: number[];
  lastIndex: number;
  observer: ResizeObserver | null;
}

/** Per-`VIEW_THAT_FITS` slot state: the candidate thresholds + last reported index. */
const fitState = new WeakMap<HTMLElement, FitSlotState>();

/** The fit rule (spec/PRIMITIVES.md): max i with thresholds[i] <= width;
 *  thresholds ascending, equal thresholds pick the lower index (stable). */
function fitIndexFor(thresholds: number[], width: number): number {
  let selected = 0;
  for (const [i, t] of thresholds.entries()) {
    if (t > width) break;
    if (i === 0 || thresholds[i - 1] !== t) selected = i;
  }
  return selected;
}

/** Apply a LIST-typed property (a `FIT_QUERY` threshold table) to a fitted slot. */
function applyFitQuery(el: HTMLElement, r: DomRenderer, thresholds: number[]): void {
  el.setAttribute("data-pathland-fit", thresholds.join(","));
  const state = ensureFitState(el, r);
  state.thresholds = thresholds;
  evaluateFit(el, r, state);
}

/** Hydrate a fitted slot from the SSR's `data-pathland-fit` attribute. */
export function hydrateFitElement(el: HTMLElement, r: DomRenderer): void {
  const raw = el.getAttribute("data-pathland-fit");
  if (raw == null) return;
  const thresholds = raw.split(",").map(Number).filter(Number.isFinite);
  applyFitQuery(el, r, thresholds);
}

/**
 * Re-report every fitted slot's CURRENT fit once — the host calls this right
 * after the WebSocket opens, because a fit report emitted at boot is dropped
 * (`onFitEvent` gates on `transport.open`, and the dropped report still sets
 * `lastIndex`, so the ResizeObserver would otherwise stay silent on an
 * unchanged width). Resetting `lastIndex` forces exactly one `FIT_CHANGED`;
 * the observer keeps reporting later band crossings.
 */
export function refreshFitSlots(r: DomRenderer): void {
  for (const el of document.querySelectorAll<HTMLElement>("[data-pathland-fit]")) {
    const state = fitState.get(el);
    if (state) {
      state.lastIndex = -1;
      evaluateFit(el, r, state);
    }
  }
}

function ensureFitState(el: HTMLElement, r: DomRenderer): FitSlotState {
  let state = fitState.get(el);
  if (!state) {
    state = { thresholds: [], lastIndex: -1, observer: null };
    fitState.set(el, state);
    if (typeof ResizeObserver !== "undefined") {
      state.observer = new ResizeObserver(() => evaluateFit(el, r, state!));
      state.observer.observe(el);
    }
  }
  return state;
}

/** Re-derive a slot's fit from its measured width, reporting only on transitions
 *  (the spec'd cadence — no size stream, only a `FIT_CHANGED` when the pick
 *  actually changes; the first measure always reports once). */
function evaluateFit(el: HTMLElement, r: DomRenderer, state: FitSlotState): void {
  const send = r.onFitEvent;
  if (!send) return;
  const width = el.getBoundingClientRect().width;
  const index = fitIndexFor(state.thresholds, width);
  if (index === state.lastIndex) return;
  state.lastIndex = index;
  const id = Number(el.getAttribute("data-pathland-id"));
  if (Number.isInteger(id) && id > 0) {
    send(encodeFittedChanged(id, index));
  }
}

/**
 * The parent a TREE op structurally mutates (for the fit-slot collapse hook).
 * INSERT/REMOVE/MOVE target the parent (`A`); DELETE targets the child (`A`),
 * whose parent is the mutated container (a deleted candidate's wrapper sits
 * under the slot).
 */
function treeOpParent(op: Opcode, r: DomRenderer): HTMLElement | null {
  const id = op.command === CMD_DELETE_NODE ? null : op.a;
  if (id != null && id > 0) {
    const parent = r.byId.get(id) as HTMLElement | undefined;
    return parent ?? null;
  }
  if (op.command === CMD_DELETE_NODE) {
    const child = r.byId.get(op.a) as HTMLElement | undefined;
    return child?.parentElement ?? null;
  }
  return null;
}

/**
 * The nearest gated SSR fit slot (`data-pathland-fit-cands`) an op structurally
 * mutates, or null. The mutated parent is resolved by `treeOpParent`; `closest`
 * includes the slot itself (the downgrade's REMOVE/DELETE targets the slot's
 * candidate). Used to record slots to reconcile after the batch.
 */
function nearestGatedFitSlot(op: Opcode, r: DomRenderer): HTMLElement | null {
  const parent = treeOpParent(op, r);
  return parent?.closest<HTMLElement>("[data-pathland-fit-cands]") ?? null;
}

/**
 * N→1 fit-slot reconcile (issue #141), run AFTER a batch: the SSR snapshot form
 * laid out EVERY candidate behind `data-pathland-fit-cand` wrappers gated by
 * `@container` rules (a `style[data-pathland-fit]` element) and made the slot a
 * `container-name` container. The app's downgrade to a single selected child
 * removes the unselected candidates; once the slot holds a SINGLE live candidate
 * it is the ordinary live form, so tear the snapshot presentation down: unwrap the
 * surviving candidate, drop the now-empty wrappers, strip `data-pathland-fit-cands`
 * + the container name/type, and drop the slot's band rules.
 *
 * Gating on the slot's FINAL state (rather than on any structural removal) is what
 * keeps the gate intact when a fit swap merely drops a child INSIDE a candidate
 * (a band crossing) — unwrapping then would expose every candidate (the "all
 * branches rendered" bug).
 */
function reconcileFitGate(slot: HTMLElement): void {
  if (!slot.hasAttribute("data-pathland-fit-cands")) {
    return;
  }
  const wrappers = Array.from(slot.children).filter(
    (n): n is HTMLElement => n instanceof HTMLElement && n.hasAttribute("data-pathland-fit-cand"),
  );
  // A wrapper is a LIVE candidate while it still holds its candidate element (the
  // app's downgrade removes the element, leaving an empty wrapper behind).
  const live = wrappers.filter((w) => w.firstElementChild !== null);
  if (live.length > 1) {
    return; // still gated: the CSS band keeps showing exactly one candidate
  }
  // Single (or zero) live candidate → the downgrade completed: unwrap the survivor
  // (it carried the id + styles; the wrapper was purely presentational) and drop
  // every now-empty wrapper.
  const survivor = live[0]?.firstElementChild;
  if (survivor) {
    live[0]!.replaceWith(survivor);
  }
  for (const wrapper of wrappers) {
    if (wrapper.parentNode === slot) {
      wrapper.remove();
    }
  }
  slot.removeAttribute("data-pathland-fit-cands");
  slot.style.removeProperty("container-type");
  slot.style.removeProperty("container-name");
  const id = slot.getAttribute("data-pathland-id");
  if (id) {
    dropFitBandRules(Number(id));
  }
}

/**
 * Remove a slot's `@container pf-<id>` band rules from the managed
 * `style[data-pathland-fit]` element (created by the SSR head or the client's
 * rule manager). Called when a snapshot slot collapses to the live single-child
 * form — the leftover rules would otherwise keep gating nothing (harmless), but
 * the element must not grow stale rules across resyncs.
 */
function dropFitBandRules(slotId: number): void {
  const style = document.querySelector<HTMLStyleElement>("style[data-pathland-fit]");
  if (!style) return;
  const blocks = style.textContent?.split(/\n/) ?? [];
  // Match the slot's `@container pf-<id>` at a word boundary so slot `1` never
  // matches slot `10`/`11`… (multi-digit ids are common once nested fit slots
  // exist).
  const marker = new RegExp(`@container pf-${slotId}\\b`);
  const kept: string[] = [];
  let skip = false;
  for (const line of blocks) {
    if (!skip && marker.test(line)) {
      skip = true;
    }
    if (skip) {
      if (line.includes("}")) {
        skip = false;
      }
      continue;
    }
    kept.push(line);
  }
  const text = kept.join("\n");
  style.textContent = text;
  // Keep a live sheet in sync where supported.
  try {
    style.sheet?.replaceSync?.(text);
  } catch {
    // happy-dom / older engines — textContent is the source of truth.
  }
}

/** Test-only: tear a fitted slot's observer down (mirrors CMD_DELETE_NODE). */
export function destroyFitElement(el: HTMLElement): void {
  const state = fitState.get(el);
  if (state?.observer) {
    state.observer.disconnect();
  }
  fitState.delete(el);
}

/** Drop every registry side-entry for a deleted subtree (a DELETE_NODE covers
 *  the whole subtree): byId + per-node media samplers / fit observers. A node
 *  left behind in `byId` is a detached-but-"live" element a later op could
 *  reuse and double-parent (spec OPCODE.md — insert/delete ordering). */
function purgeSubtreeRegistry(host: Element, r: DomRenderer): void {
  const nodes = [
    host,
    ...Array.from(host.querySelectorAll<HTMLElement>("[data-pathland-id]")),
  ];
  for (const node of nodes) {
    if (!(node instanceof Element)) {
      continue;
    }
    const id = Number(node.getAttribute("data-pathland-id"));
    if (Number.isInteger(id) && id > 0) {
      r.byId.delete(id);
    }
    const media = mediaElementOf(node as HTMLElement);
    if (media) {
      const st = mediaState.get(media);
      if (st?.reportTimer) {
        window.clearInterval(st.reportTimer);
      }
      mediaState.delete(media);
    }
    const fit = fitState.get(node as HTMLElement);
    if (fit?.observer) {
      fit.observer.disconnect();
    }
    fitState.delete(node as HTMLElement);
  }
}

/** Detach `child` from any OTHER parent before insertion so a stale pooled /
 *  wrong-parent child can never be double-inserted into `container`. */
function detachIfWrongParent(container: Node, child: Node): void {
  const p = child.parentNode;
  if (p && p !== container) {
    p.removeChild(child);
  }
}

/** The media registry (spec/MEDIA.md): per **controller** id, the element that
 *  owns the resource + transport, and every `VIDEO` surface mirroring it. Keyed
 *  by controller id rather than by emission order, so a surface that arrives
 *  before its controller, or a controller that arrives after its surface, still
 *  binds — the entry is shared and reconciled from both directions. */
interface MediaEntry {
  /** The controller's playback element (null until its `MEDIA_SOURCE` arrives). */
  controllerMedia: HTMLVideoElement | null;
  /** The `VIDEO` surfaces mirroring this controller. */
  surfaces: Set<HTMLVideoElement>;
}

const mediaRegistry = new Map<number, MediaEntry>();

function mediaEntry(controllerId: number): MediaEntry {
  let entry = mediaRegistry.get(controllerId);
  if (!entry) {
    entry = { controllerMedia: null, surfaces: new Set() };
    mediaRegistry.set(controllerId, entry);
  }
  return entry;
}

/** Copy a controller's transport state onto its bound `VIDEO` surfaces, dropping
 *  surfaces that have left the DOM (a removed subtree must not keep playing). */
function mirrorToSurfaces(controllerId: number, media: HTMLMediaElement): void {
  const entry = mediaRegistry.get(controllerId);
  if (!entry) {
    return;
  }
  if (media instanceof HTMLVideoElement) {
    entry.controllerMedia = media;
    // The controller owns the resource but a bound surface carries the audio:
    // silence the controller element. Applied here (not only at surface-bind
    // time) so it holds whichever side arrives first.
    if (entry.surfaces.size > 0) {
      media.muted = true;
    }
  }
  const surfaces = entry.surfaces;
  for (const video of surfaces) {
    if (!video.isConnected) {
      surfaces.delete(video);
      continue;
    }
    if (media.src && video.src !== media.src) {
      video.src = media.src;
    }
    video.volume = media.volume;
    video.muted = media.muted;
    video.loop = media.loop;
    if (Number.isFinite(media.currentTime) && Math.abs(video.currentTime - media.currentTime) > 0.25) {
      video.currentTime = media.currentTime;
    }
    if (!media.paused && video.paused) {
      const p = video.play();
      if (p && typeof p.catch === "function") {
        p.catch(() => undefined);
      }
    } else if (media.paused && !video.paused) {
      video.pause();
    }
  }
}

/** Bind a `VIDEO` surface to its controller (`MEDIA_CONTROLLER_ID`): adopt the
 *  controller's resource + current transport and mirror it from then on. The
 *  controller element is silenced (the surface carries the audio), while the
 *  surface reports media events keyed to the controller id (spec/MEDIA.md). */
function bindVideoSurface(el: HTMLElement, r: DomRenderer, controllerId: number): void {
  const video = el.matches("video")
    ? (el as HTMLVideoElement)
    : el.querySelector<HTMLVideoElement>("video");
  if (!video) {
    return;
  }
  const controller = r.byId.get(controllerId);
  const controllerMedia = controller instanceof HTMLElement
    ? ensureMediaElement(controller, PROP_MEDIA_SOURCE)
    : null;
  if (controllerMedia) {
    controllerMedia.muted = true; // the surface carries the audio
  }
  // Register the surface against the controller id. A surface may be emitted
  // *before* its controller (or the controller's `MEDIA_SOURCE` may arrive
  // later) — mirroring happens on whichever side arrives second, because both
  // resolve the same registry entry.
  const entry = mediaEntry(controllerId);
  entry.surfaces.add(video);
  if (controllerMedia) {
    mirrorToSurfaces(controllerId, controllerMedia);
  } else if (entry.controllerMedia) {
    mirrorToSurfaces(controllerId, entry.controllerMedia);
  }
  setupMediaElement(el, r, controllerId);
  finalizeNativeMedia(el);
}

/** Apply a media control property: drive the media element, suppress the echo,
 *  and wire its listeners. */
function applyMediaProperty(el: HTMLElement, r: DomRenderer, propId: number, valueType: number, bits: number): void {
  const media = ensureMediaElement(el, PROP_MEDIA_SOURCE);
  if (!media) {
    return;
  }
  setupMediaElement(el, r);
  const controllerId = Number(el.getAttribute("data-pathland-id"));
  const state = mediaState.get(media);
  if (propId === PROP_PLAYBACK_STATE) {
    const playing = (valueType === VAL_U8 ? bits & 0xff : bits) !== 0;
    if (state) {
      state.playing = playing;
    }
    if (playing) {
      // The play/pause action is a server round-trip, so this runs after the
      // click's user activation has expired: `playMedia` handles the autoplay
      // rejection (retried on the next trusted gesture) and logs real failures.
      playMedia(media);
    } else {
      media.pause();
    }
    if (state) {
      state.suppressUntil = performance.now() + 100;
    }
  } else if (propId === PROP_MEDIA_POSITION) {
    // A seek only when it is meaningful (spec/EVENTS.md Media echo guard): the
    // app echoes every timeupdate back as MEDIA_POSITION, so a write matching
    // the position we last REPORTED must not seek — even when network delay
    // means currentTime has advanced (per-second jitter otherwise). A real seek
    // (user drag / prev / next) to a different position still fires.
    const target = f32FromBits(bits);
    const reported = state ? state.lastReported : media.currentTime;
    if (Math.abs(reported - target) > 0.25) {
      media.currentTime = target;
      if (state) {
        state.suppressTimeUntil = performance.now() + 250;
      }
    }
  } else if (propId === PROP_MEDIA_VOLUME) {
    // Echo guard: a write matching the volume we last reported is the app
    // echoing MEDIA_VOLUME_CHANGED back — skip it (it would re-trigger the
    // native volumechange echo). A genuine user change still applies.
    const target = Math.min(1, Math.max(0, f32FromBits(bits)));
    const reported = state ? state.lastReportedVolume : -1;
    if (reported < 0 || Math.abs(reported - target) > 0.01) {
      media.volume = target;
      if (state) {
        state.suppressUntil = performance.now() + 100;
      }
    }
  } else if (propId === PROP_MEDIA_MUTED) {
    media.muted = (valueType === VAL_U8 ? bits & 0xff : bits) !== 0;
    if (state) {
      state.suppressUntil = performance.now() + 100;
    }
  } else if (propId === PROP_MEDIA_LOOP) {
    media.loop = (valueType === VAL_U8 ? bits & 0xff : bits) !== 0;
  } else if (propId === PROP_MEDIA_RATE) {
    const rate = f32FromBits(bits);
    if (rate > 0) {
      media.playbackRate = rate;
    }
  }
  // Keep any bound `VIDEO` surface in step with the controller.
  mirrorToSurfaces(controllerId, media);
}

/** A source change resets the media element to a paused, loading state — even
 *  when it was playing. If the app last requested "playing", resume playback on
 *  the new source (a skip/auto-advance must keep playing, not require a manual
 *  pause+play). The autoplay-policy outcome is handled by `playMedia`. */
function resumeIfPlaying(el: HTMLElement): void {
  const media = mediaElementOf(el);
  const state = media ? mediaState.get(media) : undefined;
  if (media && state && state.playing) {
    playMedia(media);
  }
}

/** A live-created media node with no control children renders with native
 *  `controls` (the default AudioStyle/VideoStyle), mirroring the Rust SSR. */
function finalizeNativeMedia(el: HTMLElement): void {
  const media = el.matches("audio,video")
    ? (el as HTMLMediaElement)
    : el.querySelector<HTMLMediaElement>("audio,video");
  if (!media) {
    return;
  }
  const hasCustomChildren = el.matches("audio,video")
    ? el.childElementCount > 0
    : el.childElementCount > 1;
  if (!hasCustomChildren) {
    media.controls = true;
  }
}

/** Morph a bare media element into a `.pathland-media` wrapper (a node gaining
 *  custom control children), preserving the node's identity + style and moving
 *  the media element inside — the structure the Rust SSR emits. */
function mediaToWrapper(el: HTMLElement, r: DomRenderer): HTMLElement {
  // Idempotent: a media element already inside a `.pathland-media` wrapper is
  // already materialized — re-wrapping here would nest wrappers and can turn a
  // later child insert into inserting the wrapper into its own audio (a
  // HierarchyRequestError). Return the existing wrapper unchanged.
  const existing = el.parentElement;
  if (existing?.classList.contains("pathland-media")) {
    return existing;
  }
  const wrapper = document.createElement("div");
  wrapper.className = "pathland-media";
  wrapper.setAttribute("data-pathland-media", "");
  for (const attr of Array.from(el.attributes)) {
    if (attr.name === "style") {
      wrapper.style.cssText = el.style.cssText;
    } else {
      wrapper.setAttribute(attr.name, attr.value);
    }
  }
  // A custom-control surface body drops the native controls (the children are the
  // control UI), matching the Rust SSR's `.pathland-media` wrapper.
  (el as HTMLMediaElement).controls = false;
  const prevParent = el.parentNode;
  el.removeAttribute("data-pathland-id");
  el.style.cssText = "";
  wrapper.append(el);
  // Substitute the wrapper for the media element in its ORIGINAL parent. The
  // parent must be captured BEFORE the append — after it, `el.parentNode` is
  // the wrapper itself, and replacing it with the wrapper would self-insert
  // ("The new node is a parent of the node to insert to" / HierarchyRequestError).
  if (prevParent) {
    prevParent.replaceChild(wrapper, el);
  }
  const id = Number(wrapper.getAttribute("data-pathland-id") ?? 0);
  if (id) {
    r.byId.set(id, wrapper);
  }
  const c = componentByNode.get(el);
  if (c !== undefined) {
    componentByNode.set(wrapper, c);
  }
  return wrapper;
}
// --- virtualized lazy stacks (spec/LAYOUT.md §Virtual extent) ---

const lazyRanges = new WeakMap<HTMLElement, { first: number; count: number }>();

function lazyNumber(el: HTMLElement, key: string, fallback = 0): number {
  const raw = (el.dataset as Record<string, string | undefined>)[key];
  if (raw == null) {
    return fallback;
  }
  const value = Number.parseFloat(raw);
  return Number.isFinite(value) ? value : fallback;
}

function listensVisibleRange(el: HTMLElement): boolean {
  const raw = el.getAttribute("data-event-listeners");
  const mask = raw == null ? 0 : Number(raw);
  return Number.isFinite(mask) && (mask & LISTEN_VISIBLE_RANGE) !== 0;
}

function lazyChildCount(el: HTMLElement): number {
  let count = 0;
  for (const child of Array.from(el.children)) {
    if (child instanceof HTMLElement) {
      count++;
    }
  }
  return count;
}

function lazyExtents(el: HTMLElement): number[] | null {
  const raw = el.dataset.pathlandItemExtents;
  if (!raw) {
    return null;
  }
  const values = raw
    .split(",")
    .map((part) => Number.parseFloat(part))
    .filter((value) => Number.isFinite(value));
  return values.length > 0 ? values : null;
}

function nearestScroller(el: HTMLElement): HTMLElement | null {
  let node = el.parentElement;
  while (node && node !== document.body && node !== document.documentElement) {
    const style = getComputedStyle(node);
    if (/(auto|scroll|overlay)/.test(style.overflowY) || /(auto|scroll|overlay)/.test(style.overflowX)) {
      return node;
    }
    node = node.parentElement;
  }
  return null;
}

const LAZY_PADDING_PROP = {
  top: "paddingTop",
  right: "paddingRight",
  bottom: "paddingBottom",
  left: "paddingLeft",
} as const;

type LazyPaddingSide = "top" | "right" | "bottom" | "left";

/**
 * The app's base padding for one edge. SSR emits it on
 * `data-pathland-base-padding-*`; a live-created element caches its computed
 * base once on the first refresh. The virtual leading/trailing is added on top
 * and must be able to shrink again when the window moves back up.
 */
const lazyBasePaddings = new WeakMap<HTMLElement, Record<LazyPaddingSide, number>>();

function lazyBase(el: HTMLElement, side: LazyPaddingSide): number {
  const attr = el.getAttribute(`data-pathland-base-padding-${side}`);
  if (attr != null) {
    const value = Number.parseFloat(attr);
    return Number.isFinite(value) ? value : 0;
  }
  let bases = lazyBasePaddings.get(el);
  if (!bases) {
    const computed = getComputedStyle(el);
    bases = {
      top: Number.parseFloat(computed[LAZY_PADDING_PROP.top]) || 0,
      right: Number.parseFloat(computed[LAZY_PADDING_PROP.right]) || 0,
      bottom: Number.parseFloat(computed[LAZY_PADDING_PROP.bottom]) || 0,
      left: Number.parseFloat(computed[LAZY_PADDING_PROP.left]) || 0,
    };
    lazyBasePaddings.set(el, bases);
  }
  return bases[side];
}

/** Recompute a windowed lazy stack's virtual padding from its current window. */
function refreshLazyPadding(el: HTMLElement): void {
  const axis = el.getAttribute("data-pathland-lazy");
  if (axis == null) {
    return;
  }
  // The virtual padding compensates for the window slide. Browser scroll
  // anchoring would second-guess those padding changes and make the list jump;
  // ensure it is off even when hydrating SSR markup from an older host.
  const scroller = nearestScroller(el);
  if (scroller) {
    scroller.style.overflowAnchor = "none";
  }
  const count = lazyNumber(el, "pathlandItemCount");
  const extent = lazyNumber(el, "pathlandItemExtent");
  const first = lazyNumber(el, "pathlandFirstItemIndex");
  const spacing = Math.max(0, lazyNumber(el, "pathlandItemSpacing"));
  if (!(extent > 0)) {
    return;
  }
  const stride = extent + spacing;
  const tracks = Math.max(1, lazyNumber(el, "pathlandLazyTracks", 1));
  const childCount = lazyChildCount(el);
  const units = Math.ceil(childCount / tracks);
  const extents = lazyExtents(el);
  let leading: number;
  let trailing: number;
  if (extents) {
    const firstOffset = lazyNumber(el, "pathlandFirstItemOffset", first * stride);
    const totalExtent = lazyNumber(
      el,
      "pathlandTotalExtent",
      count * extent + Math.max(0, count - 1) * spacing,
    );
    const windowExtent =
      extents.reduce((sum, value) => sum + value, 0) +
      Math.max(0, extents.length - 1) * spacing;
    leading = firstOffset;
    trailing = Math.max(0, totalExtent - firstOffset - windowExtent);
  } else {
    leading = first * stride;
    trailing = Math.max(0, count - first - units) * stride;
  }
  const cells = Array.from(el.children).filter(
    (c): c is HTMLElement => c instanceof HTMLElement,
  );
  if (el.hasAttribute("data-pathland-lazy-grid")) {
    // Grid window: expose the full row/column count and each cell's position.
    if (!el.hasAttribute("role")) {
      el.setAttribute("role", "grid");
    }
    const vertical = axis !== "horizontal";
    el.setAttribute("aria-rowcount", String(vertical ? count : tracks));
    el.setAttribute("aria-colcount", String(vertical ? tracks : count));
    cells.forEach((cell, i) => {
      if (!cell.hasAttribute("role")) {
        cell.setAttribute("role", "gridcell");
      }
      const unit = first + Math.floor(i / tracks);
      const offset = i % tracks;
      cell.setAttribute("aria-rowindex", String(vertical ? unit + 1 : offset + 1));
      cell.setAttribute("aria-colindex", String(vertical ? offset + 1 : unit + 1));
    });
  } else {
    // List window: expose the full list size/position even though only the
    // window is in the DOM.
    if (!el.hasAttribute("role")) {
      el.setAttribute("role", "list");
    }
    cells.forEach((row, i) => {
      if (!row.hasAttribute("role")) {
        row.setAttribute("role", "listitem");
      }
      row.setAttribute("aria-setsize", String(count));
      row.setAttribute("aria-posinset", String(first + i + 1));
    });
  }
  if (axis === "horizontal") {
    el.style.paddingLeft = `${lazyBase(el, "left") + leading}px`;
    el.style.paddingRight = `${lazyBase(el, "right") + trailing}px`;
    el.style.paddingTop = `${lazyBase(el, "top")}px`;
    el.style.paddingBottom = `${lazyBase(el, "bottom")}px`;
  } else {
    el.style.paddingTop = `${lazyBase(el, "top") + leading}px`;
    el.style.paddingBottom = `${lazyBase(el, "bottom") + trailing}px`;
    el.style.paddingLeft = `${lazyBase(el, "left")}px`;
    el.style.paddingRight = `${lazyBase(el, "right")}px`;
  }
  el.setAttribute("data-pathland-lazy-padded", "");
}

/** The absolute item range that intersects the nearest scroll viewport. */
function lazyVisibleRange(el: HTMLElement): { first: number; count: number } | null {
  const axis = el.getAttribute("data-pathland-lazy");
  const count = lazyNumber(el, "pathlandItemCount");
  const extent = lazyNumber(el, "pathlandItemExtent");
  const spacing = Math.max(0, lazyNumber(el, "pathlandItemSpacing"));
  if (axis == null || !(count > 0) || !(extent > 0)) {
    return null;
  }
  const stride = extent + spacing;
  const virtualExtent = count * extent + Math.max(0, count - 1) * spacing;
  const rect = el.getBoundingClientRect();
  const scroller = nearestScroller(el);
  let start: number;
  let end: number;
  if (scroller) {
    const scrollRect = scroller.getBoundingClientRect();
    if (axis === "horizontal") {
      const elementLeft = rect.left - scrollRect.left + scroller.scrollLeft;
      start = scroller.scrollLeft - elementLeft;
      end = start + scroller.clientWidth;
    } else {
      const elementTop = rect.top - scrollRect.top + scroller.scrollTop;
      start = scroller.scrollTop - elementTop;
      end = start + scroller.clientHeight;
    }
  } else if (axis === "horizontal") {
    start = -rect.left;
    end = start + window.innerWidth;
  } else {
    start = -rect.top;
    end = start + window.innerHeight;
  }
  const clampedStart = Math.max(0, Math.min(virtualExtent, start));
  const clampedEnd = Math.max(clampedStart, Math.min(virtualExtent, end));

  const extents = lazyExtents(el);
  if (extents) {
    const first = lazyNumber(el, "pathlandFirstItemIndex");
    const firstOffset = lazyNumber(el, "pathlandFirstItemOffset", first * stride);
    let cursor = firstOffset;
    let firstVisible = -1;
    let lastVisible = -1;
    for (let i = 0; i < extents.length; i++) {
      const itemStart = cursor;
      const itemEnd = cursor + extents[i]!;
      if (itemEnd > clampedStart && itemStart < clampedEnd) {
        if (firstVisible < 0) {
          firstVisible = first + i;
        }
        lastVisible = first + i;
      }
      cursor = itemEnd + spacing;
    }
    if (firstVisible < 0) {
      // The viewport is outside the emitted window; estimate from the default
      // extent so the app can emit a covering window.
      const estimate = Math.max(0, Math.floor((clampedStart - firstOffset) / stride));
      const index = Math.min(count - 1, Math.max(0, first + estimate));
      return { first: index, count: 1 };
    }
    return { first: firstVisible, count: lastVisible - firstVisible + 1 };
  }

  const first = Math.max(0, Math.min(count, Math.floor(clampedStart / stride)));
  const last = Math.max(first, Math.min(count, Math.ceil(clampedEnd / stride)));
  return { first, count: Math.max(0, last - first) };
}

/**
 * Restore scroll offsets captured by {@link resetRenderedOutput} once the
 * replacement tree has materialized their elements. A snapshot may span several
 * batches, and setting `scrollTop` before the virtual extent exists clamps it to
 * zero, so an entry is kept for a later batch until the element can hold the
 * saved offset.
 *
 * Returns true when at least one offset was applied (the caller then re-reports
 * the lazy windows from the restored position).
 */
function restorePendingScroll(r: DomRenderer): boolean {
  let restored = false;
  for (const [id, position] of Array.from(pendingScrollRestore)) {
    const el = r.byId.get(id);
    if (!(el instanceof HTMLElement)) {
      continue;
    }
    const maxTop = Math.max(0, el.scrollHeight - el.clientHeight);
    const maxLeft = Math.max(0, el.scrollWidth - el.clientWidth);
    // Defer until the rebuilt element has enough content to hold the offset; a
    // set before the replacement rows/padding exist clamps silently to zero.
    const materialized =
      (position.top === 0 || maxTop > 0) && (position.left === 0 || maxLeft > 0);
    if (!materialized) {
      continue;
    }
    if (position.top > 0) {
      el.scrollTop = Math.min(position.top, maxTop);
    }
    if (position.left > 0) {
      el.scrollLeft = Math.min(position.left, maxLeft);
    }
    pendingScrollRestore.delete(id);
    restored = true;
  }
  return restored;
}

/**
 * Refresh every windowed lazy stack's virtual padding and report its visible
 * range when it changed (spec/EVENTS.md §Visible range). Called after each
 * applied batch, after hydration, and on scroll/resize.
 */
/** Refresh virtual padding without reporting a visible range. */
function refreshLazyPaddings(): void {
  for (const el of document.querySelectorAll<HTMLElement>("[data-pathland-lazy]")) {
    refreshLazyPadding(el);
  }
}

export function refreshLazyWindows(r: DomRenderer, force = false): void {
  for (const el of document.querySelectorAll<HTMLElement>("[data-pathland-lazy]")) {
    refreshLazyPadding(el);
    const range = lazyVisibleRange(el);
    if (!range) {
      continue;
    }
    const previous = lazyRanges.get(el);
    if (!force && previous && previous.first === range.first && previous.count === range.count) {
      continue;
    }
    lazyRanges.set(el, range);
    if (!listensVisibleRange(el)) {
      continue;
    }
    const id = Number(el.getAttribute("data-pathland-id"));
    if (Number.isInteger(id) && id > 0 && r.onVisibleRangeEvent) {
      r.onVisibleRangeEvent(encodeVisibleRange(id, range.first, range.count));
    }
  }
}
