# ADR-0020: Scroll-to-item reveal for lazy containers

**Status:** Accepted
**Recorded:** 2026-12-02
**Scope:** META control commands, lazy-window selection, JVM DSL, DOM renderer, focus reveal
**Supersedes:** None (extends ADR-0014/ADR-0018)

## Context

A windowed lazy stack/grid emits only the visible window plus a prefetch margin.
Keyboard navigation can move the selection outside that window (End, Home, a
large arrow jump, or a programmatic focus move). Without a reveal mechanism the
selected row is not materialized, and ADR-0014's row pinning would union
the whole gap between the viewport and the target — an O(gap) emission that can
be thousands of rows.

The renderer already reveals a newly focused node (ADR-0018, `SET_FOCUS`), but:

- it cannot focus a row that is not materialized, so the pin or a window jump is
  still needed to get the target into the tree; and
- the reveal must use the batch's final lazy padding. Today the DOM applies the
  reveal before the window's virtual padding is refreshed, so the scroll target
  is stale.

Selection also must not change when the user merely scrolls an unfocused list.
The previous JVM clamp moved `selectedIndex` to keep a visible roving tab stop;
that is surprising and is removed by this decision.

## Decision

- Scrolling never changes the app-owned `selectedIndex`. The selected row is
  materialized only while the emitted window covers it; offscreen it unmounts
  and returns selected when scrolled back (refined by
  [ADR-0022](0022-bounded-lazy-selection-materialization.md)).
- Add `META::SCROLL_TO_ITEM` (guest → host, command `0x0A`): `A` = lazy
  container node id, `B` = absolute item index, `C` = alignment (`0` nearest,
  `1` start, `2` center, `3` end). The renderer computes the item's virtual
  offset from the container's window properties and scrolls the nearest
  viewport. It does not focus and does not materialize unmounted rows.
- On a focused keyboard selection change, the engine emits `SCROLL_TO_ITEM`
  (nearest alignment) for the target and the existing focus binding emits
  `SET_FOCUS` for the materialized row. If the target is outside the emitted
  window, it also jumps the emitted window to the target (no gap union). The
  renderer applies the scroll after layout and virtual-padding refresh, then
  focuses the row.
- Focus reveal remains the renderer fallback for focus changes without a scroll
  request; it is deferred until after the batch's lazy padding refresh.

Exact requirements live in `spec/OPCODE.md` §META, `spec/EVENTS.md` §Focus
reveal, `spec/DSL.md` §Virtualized lists, and `spec/LAYOUT.md` §Virtual extent.

## Rationale

- A virtual offset is renderer-owned: only the renderer knows its scroll
  container and layout. A target index plus the container's window metadata is
  enough to scroll without a row element.
- Jumping the emitted window to the target avoids the O(gap) union while keeping
  the row-to-focus conventional: the row exists, `SET_FOCUS` follows it, and the
  renderer owns the focus ring.
- Separating scroll from focus keeps reveal usable when the app later wants a
  programmatic reveal without stealing keyboard focus, without making focus a
  property.
- Deferring focus/scroll until after padding refresh fixes the observable bug
  where a keyboard-selected row moves out of view after the window slides.

## Alternatives

- **Keep the O(gap) pin.** Simple, but a single End or programmatic focus move
  can emit an unbounded window. Rejected for keyboard reveal.
- **Window jump without a scroll command.** The engine could center the window
  and rely on focus reveal. Rejected as the primary mechanism because reveal is
  focus-coupled and renderer-specific; the explicit command also supports
  renderers without focus reveal and a future unfocused reveal.
- **Keep the unfocused selection clamp.** Rejected: selection must not change on
  scroll.
- **Renderer-owned list navigation.** Rejected by ADR-0018 for the same reasons.

## Consequences

- One new META command (`0x0A`) and manifest/JVM/Rust/TS constants.
- JVM engine + DOM client implement reveal first; GTK parity remains part of the
  existing focus/SET_FOCUS follow-up (Qt was removed by ADR-0021).
- Selection no longer pins a far offscreen row; explicit app pins are bounded
  to the current window/margin ([ADR-0022](0022-bounded-lazy-selection-materialization.md)).
- Focus reveal for near rows now waits for the batch's padding refresh; tests
  must cover the order.

## Sources and current contract

- Lazy window and pinning: [LAYOUT.md §Virtual extent](../../spec/LAYOUT.md#virtual-extent-lazy-containers).
- Authoring: [DSL.md §Virtualized lists](../../spec/DSL.md#virtualized-lists-lazyvstack--lazyhstack).
- Reveal/focus: [EVENTS.md §Focus reveal](../../spec/EVENTS.md#focus-reveal).
- Command: [OPCODE.md §META](../../spec/OPCODE.md#meta-0x04).
- Related decisions: [ADR-0014](0014-virtualized-lazy-stacks.md),
  [ADR-0018](0018-app-driven-focus-requests.md), and
  [ADR-0022](0022-bounded-lazy-selection-materialization.md) (refines the
  selection materialization policy).
