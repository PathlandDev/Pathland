# pathland-view-core (JVM engine + DSL) — implementation status

**Last updated:** November 27, 2026

The shared, framework-agnostic JVM engine, runtime and authoring DSL for the
Pathland protocol, written in Kotlin. It owns the `View` SPI and shared
authoring vocabulary, the retained-tree diff emitter,
signals/computed/effects, router, cross-platform state, and the
`dev.pathland.view.dsl` SwiftUI-shaped builders/modifiers. The opcode/wire layer
(`dev.pathland.core.protocol`, `.transport`, `.text`, `.markdown`) lives in the
pure-Java `pathland-core` module, which this module depends on. Server and
renderer modules depend on this module; Java hosts consume the Kotlin-authored
views through JVM interop. JNA ring interop lives in the opt-in
`pathland-native-core` module, so this module (and every server/native-image
build) carries no JNA.

## Implemented

- **Opcode/wire layer**: moved to the `pathland-core` module
  (`dev.pathland.core.protocol`, `.transport`, `.text`, `.markdown`). The DSL
  still re-exports the same behaviour through `Text(...)` and the emitter.
- **Signals** (`dev.pathland.view.core.signal`): `signal`/`state`/`computed`/
  `effect`/`untracked`/`batch`, synchronous glitch-free flush, equality
  suppression, error caching/retry, circular-dependency detection, and a
  thread-safe global `Scheduler`. `batch` defers the flush to the outermost
  boundary so a multi-signal update renders once. `Signals.state` binds to the
  ambient session `PersistentState` during a component render.
- **Topic subscriptions** (`dev.pathland.view.core.subscription`): a strongly
  typed `Topic<T, S>` and the DSL `topic(key, subject, initial)` (also
  `Signals.topic`). Scoped topics name an entity subject; `Topic.global(name)`
  declares an unscoped `Topic<T, GlobalSubject>` with the two-argument
  `topic(key, initial)` form. Both return a normal `Signal<T>` backed by a
  session-local mirror; the server runtime registers it with the app's hub and
  applies published values on the session actor. `SessionContext` (thread-local,
  installed by `PathlandSession` around every actor task) also exposes
  `unsubscribe`, `submit`, `isLive` (SSR vs live), and `onClose` (session
  cleanup). Resolution is lazy when a root view's field initializer runs before
  the context is installed.
- **Data sources** (`dev.pathland.view.data`): `AsyncDataSource` loads a small
  list from a blocking or `CompletionStage` loader; `PagedDataSource` loads
  offset/limit pages with a bounded cache, in-flight dedupe, `total`/`loading`/
  `error` signals, and window-driven `ensureLoaded`. A page result outside the
  latest requested window is cached (bounded) but not published to the current
  render; stale failures leave the visible loading/error state alone (ADR-0017;
  `PagedDataSourceTest` covers stale success/failure, `PagedFastScrollTest`
  covers fast back-and-forth and a range before the count). Both apply results
  on the session actor, refresh with a stale-result guard, and close with the
  session;
  SSR starts in the loading state and does not run async work. A page arrival
  publishes total/loading/version inside `Signals.batch`, so a lazy list renders
  once rather than once per signal. `ForEach(source)` renders loaded rows and
  placeholders; the lazy stack/grid call `prefetch` for the initial and adaptive
  windows. The optional
  `pathland-view-data-coroutines` module adds `fromSuspend` for both sources.
  Cursor/`hasMore` pages and topic invalidation are planned (ADR-0016 Phase 3–4).
- **State** (`dev.pathland.view.core.state`): `PersistentState`, untyped
  `StateStore`, in-memory store and provider. Kotlin `Component` state delegates
  bind directly before `body()`; the Java `State` field/binder machinery and
  annotation processor are removed.
- **Router** (`dev.pathland.view.core.router`): `Route`, `RouteTable`, `Router`,
  `Navigation`, `NavigationContainer`, `NavigationIntent`, `Params`, `Chrome`,
  `NavOp`. `NavigationLink` and the navigation helpers live in the Kotlin DSL.
- **JNA interop**: moved to `pathland-native-core` (`dev.pathland.nativecore`),
  so server runtimes do not pull JNA.
- **Emitter** (`dev.pathland.view.engine`): `Emitter`, `PathlandNode`, `ViewSlot`,
  `RenderResult`, `InputDispatcher`, `ReactiveValues`, `DateInput`, `MediaInput`.
  Implements mount/id assignment, diff-based reactive emission, node-level binding
  effects, structural reconciliation, fit/media/navigation routing, and the
  zero-opcode unchanged recompute contract. A replaced child is relinked to its
  real parent (not the tree root), so a `VIEW_THAT_FITS` swap cannot detach a
  pinned root `MEDIA_CONTROLLER` or drop its media routing. Registered `MediaController`s are
  projected as pinned, non-visual root children; `unregisterMediaController`
  removes them without touching the app tree.
- **Eager `ForEach` in stacks**: `VStack`/`HStack` render eager rows as direct
  children, so parent spacing applies between rows. The parent slot tracks the
  collection signal and reconciles row changes; row state remains scoped by item
  key (or index).
- **Shared SPI/values** (`dev.pathland.view.core`): `View`, `ViewModifier`,
  `Configurable`, `ChildrenView`, `Modified`, `ViewBuilder`,
  `Environment*`, `Platform`, `Theme*`, `MediaController`, `WindowMetadata`,
  `ProxyConfig` (including the `ssrSnapshot` opt-out), `Color`, `Length`, shared enums, style protocols, and modifier
  wrappers. `Platform.COLOR_SCHEME` carries the host-owned
  `WritableSignal<ThemeMode>` (wrapped in `Platform.ColorSchemeControl`) so a
  view can request platform/light/dark; the host emits
  `META::SET_COLOR_SCHEME`.
- **Shared engine traces**: the Kotlin DSL tests run the mount/text/property
  scenarios against the Rust-emitted PLPL fixtures under `spec/engine-traces/`,
  byte-for-byte. The canonical order lives in `spec/ENGINE.md`.
- **Tests**: `pathland-view-core` owns the signal/state and Kotlin DSL tests
  (which exercise the emitter end-to-end); `pathland-core` owns the
  protocol-manifest, frame-codec, and Markdown tests. `LazySelectionTest`
  covers container-owned focus, tap/key ordering, bounded pinning, keyboard
  scroll-to-item reveal, no row refocus/reveal while scrolling, basic
  list/list-item/selected a11y state, 1D/2D navigation, concrete grid tracks,
  adaptive-grid rejection, and the selection/pin conflict for all four lazy
  containers. `LazyRenderLifetimeTest`/`SignalScopeTest` cover render-scoped
  computed/effect disposal and bounded producer consumers under a long lazy
  scroll. `ListTest` covers the composite rows, style
  scoping, tokenized chrome (incl. dark-mode tokens), and lazy extent overhead.

## Authoring DSL (`dev.pathland.view.dsl`)

- **SwiftUI-shaped builders**: `Text` (plain, `Signal<String>`, or
  `AttributedString` / `Signal<AttributedString>`), `Image`, `Icon`, `Color`,
  `Rectangle`, `Circle`, `Ellipse`, `Capsule`, `RoundedRectangle`, `Shape`,
  `Divider`, `Spacer`, `ProgressView`, `Gauge`, `Label`, `Group`.
- **Containers**: `VStack`, `HStack`, `ZStack`, `Grid`, `GridRow`, `ScrollView`,
  `LazyVStack`, `LazyHStack`, `LazyVGrid`, `LazyHGrid`, `ViewThatFits`/`Fit`,
  `ProxyView`, `ForEach`, and the composite `List`.
- **Styles**: `ButtonStyle`, `LabelStyle`, `VideoStyle`, and `ListStyle` are
  environment-scoped (nearest wins). Built-in list styles: `PlainListStyle`,
  `GroupedListStyle`, `InsetGroupedListStyle`, `InsetListStyle`, and
  `SidebarListStyle`; `List` emits `ROLE=LIST`/`LIST_ITEM`, `SELECTED` rows, and
  adds the active style's row chrome to the lazy item extent. `SidebarListStyle`
  also scopes a sidebar label style over its rows (16pt icon, 12pt icon/title
  gap, 14pt semibold title, default/selected icon and text tokens, rounded
  selection, 8pt row padding). Lazy `List` requires `itemExtent`/`itemExtents`;
  static `List { … }` is eager.
- **Controls**: `Button` (title or label subtree), `TextField`, `SecureField`,
  `TextEditor`, `Toggle`, `Slider`, `Stepper`, `DatePicker`, `Picker`, `Menu`,
  `ColorPicker`.
- **Automatic child collection**: `VStack { Text("a"); Text("b") }` needs no
  `.children(...)`. A custom `Component` constructed inline in a block
  auto-registers; a view stored as a field is added explicitly with `+field`.
- **Scope isolation** (`@PathlandDsl`): every view builder lambda takes a
  `PathlandScope` receiver, and `PathlandScope`, `Navigation.Builder`, and the
  modifier/style `Config` receivers carry the same `@DslMarker`. An outer
  router/config receiver therefore cannot be captured implicitly inside a
  nested view builder (e.g. `fallback(...)` inside `VStack { }` is a compile
  error). Child collection itself is unchanged — the thread-local `ViewScopes`
  stack still drives auto-registration.
- **Signals**: `signal`, `computed`, `constant`, `effect`, `untracked`,
  `topic(key, subject, initial)`, `Signal<T>.value`, `WritableSignal<T>.value`,
  `Signal<T>.map`, `readonly`.
- **Slider step**: `Slider(value, range, onEditingChanged, step)` emits
  `STEP_VALUE` when `step` is set; the renderers apply it to the native range
  (absent = continuous `step="any"`).
- **Modifier sugar**: `.padding`, `.frame`, `.offset`, `.position`, `.fixedSize`,
  layout priority/z-index/aspect ratio, the full text-formatting surface,
  foreground/background/border/corner radius/shadow, visual effects, transforms,
  visibility/disabled/hit-testing, accessibility, tap/pointer events,
  **`.focusable`/`.focused`/`.onFocusChanged`/`.onKeyDown`** (focus requests,
  canonical keys), environment binding, styles, window metadata, and navigation
  intents.
- **Keyboard focus + lazy selector container (ADR-0018/ADR-0024, #204 JVM/web)**:
  `RenderResult` exposes `focusInputs`/`keyInputs`; `InputDispatcher` routes
  `FOCUS_CHANGED` and `KEY_DOWN`; the emitter emits `META::SET_FOCUS` for
  `.focused(...)` after the target's tree/property deltas and emits a clear when
  the binding becomes false. `LazyVStack`/`LazyHStack` accept an explicit pinned
  index, honored only within the current window or one window span, and an
  `onVisibleRange` hook for app-side policy. Selection does not auto-pin an
  offscreen row. A keyboard selection change whose target leaves the emitted
  window jumps the window to it and emits `META::SCROLL_TO_ITEM`; the lazy
  selector container remains the focus target, so row rematerialization never
  re-requests focus or reveals a row during ordinary scrolling.
- **`LazySelection`**: all four lazy containers accept an app-owned
  `selectedIndex` + `focusState`; the **selector container** is the single
  roving tab stop and supplies tap-to-select, 1D/2D arrow + Home/End + Enter
  navigation, keyboard `SCROLL_TO_ITEM` reveal, and `SET_FOCUS` gating. Rows are
  options, not tab stops; they carry `ROLE=LIST_ITEM` and `STATE=SELECTED` when
  selected. Scrolling never changes `selectedIndex`; the selected row is
  materialized only while the emitted window covers it and returns selected when
  scrolled back. Lazy grids map the selected item to its window unit and stop at
  row/column edges; adaptive grid tracks reject selection until a concrete track
  count is available. The API is single-select; multi-select (selection set,
  active cursor, listbox/multiselectable semantics) is deferred (ADR-0024).
- **Render-scoped signal lifetime (ADR-0023)**: each `ViewSlot` owns a
  `SignalScope`; `Signals.computed`/`effect` register with the current render,
  and `Tracked`/`ComputedSignal` dispose on slot destruction or the next render.
  Per-row computed/effect graphs are not retained in long-lived app signals.
- **Persisted state**: `Component` base class + `val count by state(0)`
  (auto-keyed by property name) or `state(0, "key")`; a `mutableState(0)` signal
  form for two-way controls.
- **Reactive bodies**: plain `if`/`when`/`for` in `body()`; `ForEach` over a static
  list or `Signal<List<T>>` with row-scoped child collection.
- **Navigation**: `navigator { route(...) }`, `NavigationStack`, `NavigationLink`,
  `isActive`, and `.navigate`/`.push`/`.replace` intents.
- **Media**: `Video(controller)` stays where the app places it; audio remains
  view-less. `controller.register()` projects a controller at the root.
- **Naming**: the composite base is `Component` (renamed from `KotlinView` now
  that the Java DSL is gone); see #174.
- **Java hosting**: a Java Spring Boot / Quarkus app mounts a Kotlin view through
  the Java-friendly `PathlandApp` functional interface
  (`return () -> MusicPlayerView.make();`). Kotlin roots expose public
  constructors and/or `@JvmStatic make(...)` factories.

## Verification gaps

- **Media swap coverage (MEDIA-COVERAGE-001):** `MediaProjectionTest` covers
  root projection, surface-first binding, root-rerender identity, and transport
  targeting. It does not establish every structural-swap frame invariant or
  native playback continuity. See the
  [traceability pilot audit](../../../docs/audits/media-controller-identity.md).

## Not implemented / gaps

- **Virtualized lazy stacks (ADR-0014)**: `LazyVStack`/`LazyHStack` containing
  a `ForEach` are windowed — extent inference, engine-owned window, keyed
  window reconcile, the window properties, and `VISIBLE_RANGE` routing are
  implemented; lazy grids use a row/column window over the same data source.
  Variable-height stacks are supported with app-declared `itemExtents`
  (`ITEM_EXTENTS`/`FIRST_ITEM_OFFSET`/`TOTAL_EXTENT`); grids use a uniform
  extent. Row-local `state(...)` is keyed by the `ForEach` item key and survives
  window eviction. The engine derives a bounded, directional prefetch from the
  `VISIBLE_RANGE` report: a viewport-scaled base margin, one report interval plus
  a latency allowance ahead, and a learned margin that grows when a report
  outruns the emitted window and relaxes on contained/final reports (ADR-0015);
  the author does not configure overscan. Selected-row materialization is
  bounded (ADR-0022); the selector container owns focus (ADR-0024). Rust DSL
  focus/key parity remains a follow-up (Qt was removed by ADR-0021). Multi-select
  is not implemented and is documented as deferred (ADR-0024).

## Package boundary

- `pathland-core` is the pure-Java opcode/wire leaf: protocol, frame codec,
  events, opcode sink, attributed text, and Markdown.
- `pathland-view-core` is the Kotlin engine + DSL module: signal/state/router,
  the `View` SPI and value types, the retained-tree emitter, and
  `dev.pathland.view.dsl`. It depends on `pathland-core`.
- `core`/`engine`/`dsl` remain logical subpackages inside `pathland-view-core`,
  with a few deliberate intra-module references (`Color`/`MediaController`/
  `Modified` materialize `PathlandNode`). Splitting the engine out would still
  require a node SPI first.
- Production runtimes/renderers (`pathland-server-core`,
  `pathland-render-html`) depend on both modules. Framework starters remain
  DSL-neutral at compile time; they mount Kotlin-authored fixture views in test
  scope.
