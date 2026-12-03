# ADR-0022: Bounded lazy selection materialization

**Status:** Proposed
**Recorded:** 2026-12-03
**Scope:** Lazy-window selection, explicit pin API, server memory
**Supersedes:** None (refines ADR-0020)

## Context

ADR-0020 kept the selected lazy row pinned even while the list was unfocused.
Because the emitted window is contiguous, selecting row 0 (the default) and
scrolling to row 500 makes the engine materialize every row from 0 to 500+.
Near the end of a 1000-row list this is effectively the whole list on every
visible-range report. On a hosted server (Quarkus on a free Render instance)
this exhausts memory quickly under ordinary scrolling.

The demo's library list is focused as a whole; the selected row itself is not
the native focus target. An offscreen selected row therefore does not need to
stay mounted for focus preservation.

## Decision

- Selection never auto-pins. `selectedIndex` remains unchanged while scrolling;
  the selected row is materialized **only while the emitted window covers it**.
  Offscreen it unmounts; when it re-enters the window it renders selected again.
- Keyboard selection changes still jump the window and emit
  `META::SCROLL_TO_ITEM`, so they always reveal the target.
- The explicit application `pin` remains, but is **bounded**: it is honored only
  within one window span of the current emitted window. A farther pin is
  ignored. Apps that need a far item must bring it into the window (e.g. via
  selection/reveal).

Exact requirements live in `spec/DSL.md` §Virtualized lists and
`spec/LAYOUT.md` §Virtual extent.

## Rationale

- The selection value is application state; it does not need to be materialized
  to remain selected. Keeping it unmounted bounds the window to the viewport and
  prefetch margin.
- The selected row's highlight is derived from the retained selection signal
  when it is recreated, so it recovers without a scroll-time clamp.
- Bounding explicit pins closes the same O(gap) hole for apps that use `pin`.

## Alternatives

- **Keep the unconditional selection pin.** Rejected: the O(gap) window is the
  memory failure this decision addresses.
- **Reinstate the scroll-time selection clamp.** Rejected: selection must not
  change on scroll (ADR-0020).
- **Remove the explicit pin API.** Not chosen; nearby pinned rows remain useful
  for focus preservation.
- **Keep explicit pins unbounded.** Rejected for a hosted server; a far pin has
  the same O(gap) cost.

## Consequences

- An offscreen selected row unmounts. Row-local state survives by key and is
  rebound when it returns; the selected highlight returns with it.
- The selected row is not the native focus target: the persistent lazy
  selector container owns focus (ADR-0024), so unmounting offscreen rows does
  not disturb list focus.
- The emitted window is bounded by the visible range plus the adaptive prefetch
  margin (ADR-0015), so page loads and delta batches stay bounded.
- Tests change: a far selected row is not emitted; a far explicit pin is
  ignored; a near explicit pin still unions.

## Sources and current contract

- Authoring: [DSL.md §Virtualized lists](../../spec/DSL.md#virtualized-lists-lazyvstack--lazyhstack).
- Window contract: [LAYOUT.md §Virtual extent](../../spec/LAYOUT.md#virtual-extent-lazy-containers).
- Reveal: [ADR-0020](0020-lazy-scroll-to-item-reveal.md).
- Focus ownership: [ADR-0024](0024-lazy-selector-owns-focus.md).
- Prefetch: [ADR-0015](0015-reactive-lazy-prefetch.md).
