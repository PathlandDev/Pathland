# ADR-0024: Lazy selectors own keyboard focus

**Status:** Proposed
**Recorded:** 2026-12-03
**Scope:** Lazy selection, keyboard focus, basic list semantics
**Supersedes:** None (refines ADR-0018 and ADR-0022)

## Context

ADR-0018 made a roving lazy **row** the focus target. When the emitted window
slides, a focused selected row can leave the window, be deleted, and later be
re-materialized with a new node id. The renderer then received a fresh
`META::SET_FOCUS` for the row, and the DOM client revealed it by scrolling it
back into view. On Chrome (including touch browsers) this fought the user's
scroll and produced repeated focus-in/focus-out churn, which flipped the
selector's focused visual state.

A lazy selector has one selected value and a list of options. The selector's
focus belongs to the stable container, not to an option row that may be
virtualized away.

## Decision

- The lazy selector **container** is the single focus/tab stop. It declares
  `FOCUS` and `KEY_DOWN`; the app's `LazySelection` handles arrows, Home/End,
  and Enter at the container.
- Rows are not native focus targets. They remain list items, are selected by
  tap, and expose their selected state.
- Tapping a row updates `selectedIndex` and requests focus for the container.
- Keyboard selection still jumps the window and emits
  `META::SCROLL_TO_ITEM`; focus stays on the persistent container, so ordinary
  scrolling never emits a row focus request or a focus reveal.
- Basic single-select semantics use the existing `ROLE=LIST` /
  `ROLE=LIST_ITEM` roles and `STATE=SELECTED` on the selected row.
- Multi-select is **deferred**. It will need a selection set, an active cursor,
  and renderer-specific listbox/multiselectable/active-descendant semantics;
  the current API remains single-select.

Exact requirements live in `spec/DSL.md` §Virtualized lists,
`spec/EVENTS.md` §Keyboard, and `spec/LAYOUT.md` §Virtual extent.

## Rationale

- The container persists across window slides, so focus is stable and scrolling
  cannot trigger a focus-reveal fight with the user.
- A selector's value survives independently of which option rows are mounted;
  the selected row can unmount and return selected.
- Existing list roles and `STATE=SELECTED` provide basic semantics without a
  protocol addition. Proper ARIA listbox/option behavior is a larger change and
  belongs with the multi-select model.

## Alternatives

- **Keep row focus and suppress reveals on rematerialization.** Rejected: it
  still leaves focus on a node that virtualization removes and must special-case
  browser focus churn.
- **Keep the selection pin so the row never unmounts.** Rejected by ADR-0022:
  a far selection can force an O(gap) window and exhaust memory.
- **Add full listbox/option/active-descendant semantics now.** Deferred: it adds
  protocol roles and an active-index surface before multi-select is designed.
- **Use native radio-group semantics.** Rejected for a virtualized selector:
  option rows are not stable enough to be individual tab stops.

## Consequences

- The selected row is no longer the native focus target. Apps that require
  row-level native focus need a custom component, not `LazySelection`.
- Selected rows unmount when they leave the window; row-local state survives by
  key and selection styling returns on remount.
- Basic list semantics expose a list container, list-item rows, and a selected
  state. Multi-select, listbox/option roles, and active-descendant announcements
  are explicitly deferred.
- Keyboard reveal remains `META::SCROLL_TO_ITEM`; `SET_FOCUS` targets the
  container and does not row-scroll on every batch.

## Sources and current contract

- Authoring: [DSL.md §Virtualized lists](../../spec/DSL.md#virtualized-lists-lazyvstack--lazyhstack).
- Keyboard/focus: [EVENTS.md §Keyboard](../../spec/EVENTS.md#keyboard).
- Window contract: [LAYOUT.md §Virtual extent](../../spec/LAYOUT.md#virtual-extent-lazy-containers).
- Refines: [ADR-0018](0018-app-driven-focus-requests.md),
  [ADR-0022](0022-bounded-lazy-selection-materialization.md).
