# ADR-0023: Render-scoped reactive signal lifetime

**Status:** Proposed
**Recorded:** 2026-12-03
**Scope:** Signal runtime, emitter slot lifecycle, lazy row retention
**Supersedes:** None

## Context

The emitter renders each component/row through `Signals.tracked`, and row bodies
and `LazySelection.decorate` create per-render `computed` signals. `Tracked.destroy()`
destroyed only its effect; `ComputedSignal` had no dispose path. A computed
stayed in its producers' strong `consumers` lists, so every evicted lazy row's
graph (and its view/slot closures) remained reachable. Scrolling a large list
therefore leaked row graphs for the session's life, even after the window was
bounded (ADR-0022).

## Decision

- Add a render-scoped `SignalScope` owned by each emitter `ViewSlot`.
- `Emitter.renderView` installs a scope around each render pass; a new scope is
  created per render and the previous scope is disposed after the new tree is
  rendered.
- `Signals.computed` and `Signals.effect` register with the current scope.
- `ComputedSignal.dispose()` resets its producer edges; `Tracked` owns and
  disposes its computed. Effects created in the scope are destroyed first, then
  computeds in reverse creation order.
- Move `LazySelection.decorate`'s per-row reads/computeds into the row render
  scope (direct reads + a constant focus signal); app row-body computeds are
  already created inside the row render.

Exact behavior remains engine-internal; no protocol or wire change.

## Rationale

- Render-owned computed signals have the same lifetime as the render output.
  Tying them to the slot render scope removes the leak without changing the
  strong producer→consumer model.
- Weak downstream consumer edges were considered, but they would change who
  keeps live effects/computeds alive and require a broader ownership contract.
- Disposing the previous scope per render also bounds the work of a
  re-rendering row, not just eviction.

## Alternatives

- **Weak consumer edges.** Not selected: fixes the leak broadly but makes effect
  retention depend on external references and changes core graph semantics.
- **Demo-only fix** (avoid computeds in `TrackRowView`/decorate). Rejected: any
  app row body can create per-render computeds; the engine/signal lifetime is
  the correct place.
- **Rely on GC of unreachable slots.** Rejected: producer `consumers` lists keep
  the graphs strongly reachable.

## Consequences

- Computed signals created during a render are owned by that render; long-lived
  app computeds must be created outside a render or explicitly retained.
- `Tracked.destroy()` now removes its computed from producer edges; tests cover
  scope/effect/computed disposal.
- Evicted lazy rows are collectable and producer `consumers` lists stay bounded
  while scrolling.

## Sources and current contract

- Emitter slot lifecycle: `lib/java/pathland-view-core/.../engine/Emitter.kt`.
- Signal primitives: `lib/java/pathland-view-core/.../core/signal/Signals.kt`.
- Lazy selection: [ADR-0022](0022-bounded-lazy-selection-materialization.md).
