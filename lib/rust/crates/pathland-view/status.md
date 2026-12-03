# pathland-view (Rust DSL) — implementation status

**Last updated:** November 26, 2026

The SwiftUI-style **view DSL** (`no_std`) building `pathland_engine::Node`
trees. Protocol contract: `spec/`, authoring surface: `spec/DSL.md`.

## Implemented

- **The three authoring operations** (spec/DSL.md §2): every concrete view
  exposes **values** (`Type::with(|c| …)` static / `view.with(|c| …)` chained),
  **modifiers** (`Type::modifiers((A, B))` / `view.modifiers((A, B))`, single or
  tuple list) and, for content-bearing views, **children**
  (`Type::children(vec![…])` / `view.children(vec![…])`). The three may be used
  at creation or chained, in any order.
- **Rich text**: `Text::attributed(...)` / `Text::markdown(...)` and the free
  `attributed_text` / `markdown_text` constructors; `TextConfig::attributed`,
  `attributed_signal`, and `markdown` set `Node::attributed_text` /
  `attributed_binding` (the shared `pathland-markdown` parser is a dependency).
- **Auto-parse**: `Text::new`/`text(...)` and `text_signal`/`TextConfig::text`
  set `Node::markdown_text`, so the engine parses inline Markdown by default;
  `Text::plain`, `Text::plain_signal`, `plain_text`, `TextConfig::plain_text`,
  and `TextConfig::plain_signal` opt out.
- **Per-view `Config`** (`TextConfig`, `StackConfig`, `GridConfig`,
  `RangeConfig`, …) with fluent setters, consumed by the value builders. Values
  move structural properties (`spacing`/`alignment`/grid counts) into the config
  (no longer modifiers).
- **Views**: `VStack`, `HStack`, `ZStack`, `Grid`, `ScrollView` (axis via
  `ScrollAxis` / `.axis(...)`, emitting `SCROLL_AXIS` when horizontal), `LazyVGrid`,
  `LazyHGrid`, `LazyVStack`, `LazyHStack`, `Text`, `Button`, `Spacer`,
  `Icon` (semantic symbols via `IconName` + `icon(…)`), `Image` (sets
  `IMAGE_SOURCE`), `Color` (dual identity: a layout-greedy View *and* a value
  passed into style modifiers), `Shape` + named `Rectangle`/`Circle`/`Capsule`/
  `Ellipse`, `Divider`, `ProgressView`, `Gauge`, `Toggle`, `Slider`,
  `TextField` (sets `PROMPT`), `TextEditor`, `Stepper`, `DatePicker`, `Picker`,
  `Menu`, `ColorPicker` (+ the `vstack!`/`hstack!` macros and
  `text`/`spacer`/`button`/`icon`/`image` free functions).
- **Modifiers** (decoupled values applied via `modifiers(...)`): `Padding`,
  `FontSize`, `FontWeight`, `Font(Font)`, `FontFamily`, `FontDesign` (the enum
  *is* the modifier), `ForegroundStyle` (no `.color()`), `Background`, `Border`,
  `Tint`, `Frame`, `Opacity`, `Hidden`, `CornerRadius`, `LineLimit`,
  `TextAlignment`, `TruncationMode`, `Offset`, `Position`, `ZIndex`,
  `PointerEvents`, `TapGesture` (`TapGesture::new(f)`).
- **No `Mod` suffix**: modifiers are named for the modifier they apply;
  `FontDesignMod` is gone (`FontDesign` is the modifier).
- **Typography** (`Font` + `TextStyle`): `Font::large_title()`…`caption2()` emit
  the predefined `TEXT_STYLE` (renderer-owned size/weight); `Font::custom(name,
  size)`, `Font::system(size)`, `Font::system_weight(size, weight)`, and
  `Font::custom_full(name, size, weight, design)` emit the raw
  `FONT_FAMILY`/`FONT_SIZE`/`FONT_WEIGHT`/`FONT_DESIGN` axes.
- **`Frame` infinity**: infinite `width`/`height` hints (`f32::INFINITY`,
  SwiftUI `maxWidth/maxHeight: .infinity`) normalize to the `size::FILL`
  sentinel on emission.
- **Composition**: blanket `ViewExt::modifiers` + `ViewModifier` for custom
  modifiers; `Modified<V>` wrapper (applies its modifier list at `build`).
  `Modified<V>` implements `Configurable`/`Children` (delegating) so the three
  operations are order-independent.
- **Alignment enum** (`Align`): Leading/Center/Trailing.
- **Design tokens**: `Color` is `Literal(u32)` | `Token(&'static str)` —
  `Color::token("color.primary")` (and `dark.*` paths) usable as a View and in
  every color-taking modifier; token refs emit as the `DESIGN_TOKEN` value type
  via `Node::token_properties` (spec/TOKENS.md).
- **Non-color token refs**: `Length` (`Literal`/`Token`) is accepted by
  `Padding`, `FontSize`, stack/grid `spacing`, `Border` width,
  `CornerRadius`, `Frame` width/height; `FontFamily::token(path)` covers
  `FONT_FAMILY` STRING tokens. Static/signal literals keep their existing
  forms; token refs are static paths only (spec DSL.md §7.1).
- **`Theme` / `AdaptiveTheme` (global overrides)**: re-exports
  `pathland_engine::Theme` and `AdaptiveTheme { light, dark }`. Emit once at
  mount via `Engine::apply_theme` / `Engine::apply_adaptive_theme`.
- **Reactive signals (Phase 1)**: a shared `Runtime`
  (`Rc<RefCell<Store>>`, `no_std` — no thread-local) with typed handles
  (`Signal<T>`/`WritableSignal<T>`, `SignalValueKind`/`IntoSignalId`), value
  signals, **computed** (lazy, memoized, equality-suppressed, chained) and
  **effect** (runs immediately, then on dependency change) signals, and
  `untracked` reads; `Engine::signal`/`computed`/`effect`/`read`/`set`. The DSL
  binds a node's **text** (`Text::with(|t| { t.text_signal(sig); })`) and a
  **property** — **every value member accepts a raw value or a signal**
  (`Reactive<T>`/`IntoReactive<T>`, spec DSL.md §2): a signal is a node-level
  binding, so a change re-emits only that node's `SET_PROPERTY`. Modifiers spell
  this `Padding(16.0)` (static) vs `Padding(sig)` (bound) — `FontSize(sig)`,
  `ForegroundStyle(sig)`, `Background(sig)`, `Opacity(sig)`,
  `Border::new(color, width)`, `CornerRadius(sig)`, `FontWeight(sig)`,
  `LineLimit(sig)`, `Offset::new(x, y)`, `Position::new(x, y)`, `ZIndex(sig)` …
  the former `Bound`/`*.bound` modifier surface is **removed**. View configs
  take signals the same way (`VStack::with(|v| { v.spacing(sig); })`, «Grid»:
  `columns`/`rows`/`spacing`, `ProgressView::value`, `Gauge` value/min/max).
  Reactive values cover the engine's `SignalValueKind`s (`f32`/`u32`/`u8`/
  `bool`); `Align` and token colors remain static (no typed signal kind yet).
- **Two-way bindings + actions (Phase 2)**: a control binds a writable signal
  and records an app-side **input sink** (a `Gesture::TextInput`/`ValueInput`/
  `DateInput` on the node, never serialized) plus the `BINDING_ID` event gate —
  `TextField`/`TextEditor` (`t.text(sig)`), `Toggle` (`t.is_on(sig)`),
  `Slider`/`Stepper` (`s.bind(sig)`, initial from the signal), `Picker`
  (`p.bind(sig)`). `Button::action(f)` wires the tap. A host collects the sinks
  with `collect_input_handlers` and routes `TEXT_CHANGED`/`VALUE_CHANGED`/
  `DATE_CHANGED` into them (the sink writes the signal; the host re-emits the
  tree to flush the delta).
- **Styles + environment (Phase 3)**: an [`Environment`] threaded through
  `View::build_env` (the `no_std` equivalent of the Java thread-local) scopes a
  subtree; `ButtonStyle` (`make_body(&ButtonConfig) -> Option<Box<dyn View>>`)
  supplies a button's content (Composite Override Mode), applied with
  `ViewExt::button_style(style)`. Built-ins `PlainButtonStyle` (native path) and
  `BorderedButtonStyle`. `ListStyle` supplies a `List`'s row/container chrome
  (`PlainListStyle`, `GroupedListStyle`, `InsetGroupedListStyle`,
  `InsetListStyle`, `SidebarListStyle`), applied with `ViewExt::list_style`.
  `SidebarListStyle` uses 8pt row padding, a 2pt transparent row gap (4pt
  between rows), and `control.radius` rounding. Custom styles implement the
  trait. The Rust list has no selection state or `Label` styling yet (the JVM
  `LazySelection`/`LabelStyle` path is JVM/web only).
- **Structural reactivity + navigation (Phase 4)**: `Conditional::when(signal,
  then, else)` builds the selected branch (the host rebuilds + re-emits; the
  engine reconciles into `TREE` deltas). Navigation: `Params` + `RouteTable`
  (`/users/:id` matching + fallback), `Router` (path signal + back-stack:
  `navigate`/`push`/`pop`/`replace`), `NavigationContainer` (builds the current
  destination and carries `ROUTE`/`NAV_DEPTH`/`NAV_CHROME` on a container slot),
  and `NavigationLink` (a button that changes the route via a router).
- **Media (Phase 6)**: `Video` — the video playback **surface**
  (`Video::new(Rc<MediaController>)` / `video(rc)`) referencing a
  `pathland_engine::MediaController`; `MediaControllerExt::attach()` on a
  controller (`Rc`) is the **non-visual marker** that materializes its
  `MEDIA_CONTROLLER` node with the transport bound (`MEDIA_SOURCE` as a reactive
  STRING binding, `PLAYBACK_STATE`/`MEDIA_POSITION`/`MEDIA_VOLUME`/`MEDIA_MUTED`/
  `MEDIA_LOOP`/`MEDIA_RATE` as property bindings). `assign_ids` pins the
  controller's id and links each surface's `MEDIA_CONTROLLER_ID`. A **`VideoStyle`**
  (`ViewExt::video_style`) supplies the surface's control content — the style reads
  the surface's controller through `VideoStyleConfig` — while the default
  `NativeVideoStyle` keeps the surface a leaf with renderer-native controls.
  **Audio has no view** — bind ordinary views to the controller's signals.
- **Persisted state (Phase 5)**: `pathland_view::state` — a platform-neutral
  `StateStore` trait (`get`/`set` by key over `SignalValue`) + the in-process
  `InMemoryStateStore`; `PersistentState::state(name, initial)` returns a
  `State<T>` that auto-loads (or the initial) and auto-saves on change (via a
  runtime effect), keyed `"{name}:{scope}"`. Rust has no annotation processor, so
  fields are wired explicitly.

## Not implemented / gaps

- **Focus/keyboard lazy-selection parity (#204)**: the JVM/web path implements
  `META::SET_FOCUS`, per-node `KEY_DOWN`/`KEY_UP`, roving lazy focus, and the
  `SCROLL_TO_ITEM` reveal; the Rust DSL/engine has no equivalent
  `LazySelection`/focus-key authoring surface yet. GTK consumes the opcodes, but
  Rust-authored apps cannot emit them.
- **Media traceability pilot:** initial VIDEO-before-`attach()` order loses its
  controller binding in `assign_ids` (MEDIA-001). Existing media tests cover
  controller-first binding and rebuilt-tree identity, not the full emitted-frame
  swap contract (MEDIA-COVERAGE-001). See the
  [audit and reproduction](../../../../docs/audits/media-controller-identity.md).
- **Reactive body + ForEach parity (Phase 2)**: the Java DSL now uses
  per-component tracked bodies (plain `if`/`switch`/`for` in `body()`, `View.of`
  inline, `ForEach.of` for lists) and has removed `Conditional`/`Case`. The Rust
  DSL still uses `Conditional::when` and build-time `if`/`match` with host rebuild
  + re-emit; tracking reads during `build()`, adding `ForEach`, and removing
  `Conditional` are the Phase 2 parity work.
- **Renderer coverage**: the GTK renderer reports `VALUE_CHANGED`/`TEXT_CHANGED`
  for Toggle/Slider/TextField/Picker; Stepper/TextEditor/DatePicker/ColorPicker
  sink wiring lands in the DSL but the renderer side for some controls is still
  to come. Date/color two-way is not wired (needs `SET_DATE`).
- **Styles**: `ButtonStyle` + `VideoStyle` + `ListStyle` (there is no `Label`
  view in the Rust DSL, so `LabelStyle` has no target). The environment carries
  the button-, video-, and list-style slots (no arbitrary typed keys).
- **Navigation**: links hold a router explicitly (no nearest-enclosing-router
  resolution / `NavigationIntent`); `NAVIGATE` event routing is app-side; no
  `Label`/`GridRow` components.
- **State backends**: only the in-memory `StateStore` ships in Rust (the Java
  library has Redis + in-memory; File/SQLite/LocalStorage/NVS are future).
- **`ViewThatFits` (VIEW_THAT_FITS 0x17 / FIT_QUERY LIST / FIT_CHANGED)** is
  **authored** (`ViewThatFits::new(Vec<Fit>)` + `Fit::new(view, minWidth)` /
  `Fit::any`) emitting the slot + its single selected child + the `FIT_QUERY`
  list; **reactive selection is fixed** — only the Java DSL's structural slot
  reacts to `FIT_CHANGED`.
- No `ACTION_ID`/`BINDING_ID` helpers; `Toggle`/`Picker`/`Menu` lack typed
  value APIs (raw tokens only).
- **Virtualized lazy stacks (ADR-0014)**: `ForEach<T>` is a lazy data source;
  `LazyVStack`/`LazyHStack` consume it, infer/declare the item extent, emit
  `ITEM_COUNT`/`ITEM_EXTENT`/`FIRST_ITEM_INDEX`, and build only the shared
  host-managed window. Variable item extents are supported via
  `ForEach::item_extents(vec![…])` (emitted as
  `ITEM_EXTENTS`/`FIRST_ITEM_OFFSET`/`TOTAL_EXTENT`). `LazyVGrid`/`LazyHGrid`
  consume the same source with a row/column unit window. Window children are
  reconciled by item key: `ForEach` keeps a persistent `key → id block` map, so
  retained rows and their subtrees keep their ids across a slide (`assign_ids`
  keeps new blocks above the map's high-water mark). `ForEach::visible_handle()`
  exposes `VisibleWindow::set_visible_range(first, count, elapsed_ms)` with the
  same velocity-based prefetch as the JVM engine (ADR-0015).

## Verified by

`cargo test -p pathland-view` — the three operations (static + chained, any
order), per-view config, tuple/single modifier lists, custom modifiers,
`assign_ids`, tap-gesture listener wiring, token refs, grid counts, named
shapes, `ViewThatFits`, and the media surface (`Video` + `attach()`: the
controller's node + transport bindings, the pinned/stable controller id across a
structural swap, and its `MEDIA_CONTROLLER_ID` link, plus the reactive
`MEDIA_SOURCE` re-emit). Workspace `cargo test` green; `lib/rust/check-wasm.sh`
(`no_std` preserved).
