# Pathland Primitive Views

**Wire protocol version:** 1
**Status:** Draft
**Last Updated:** October 15, 2026

---

## Introduction

This document is the **semantic catalog of primitive nodes** the Pathland
protocol supports, organized by the three structural categories that drive
rendering. The **server** (the application/engine) dictates *what* the UI is —
structure, content, and intent. The **client platform renderer** measures
layout geometry, handles font/image assets, and maps each node onto that
platform's native elements, delegating interaction to native OS controls
wherever possible.

Every primitive maps to a protocol component type (`TREE::CREATE_NODE`), the
modifiers that shape it ([MODIFIERS.md](./MODIFIERS.md)), and the core events it
can produce ([EVENTS.md](./EVENTS.md)). This file is **implementation-ready**: a
renderer (GTK, HTML/SSR, or a new backend) can be written from
these tables alone. The wire encoding rules live in
[OPCODE.md](./OPCODE.md); this file does not repeat them.

### Structural categories

The protocol splits all supported nodes into three structural categories (the
component ID ranges are definitive — see [Definitive Opcode
Mapping Range](#definitive-opcode-mapping-range)):

| Range | Category | Behavior |
|-------|----------|----------|
| `0x01`–`0x0F` | **Primitive Drawing Nodes** | Low-level, non-decomposable building blocks (`Text`, `Image`, `Color`, `Shape`, `Divider`, `Spacer`, `ProgressView`, `Gauge`). The server dictates exact visual content and structural properties. The client measures layout geometry, handles font/image assets, and paints native elements. They hold **no independent interaction state machines**. |
| `0x10`–`0x1F` | **Layout & Container Primitives** | Structural arrangement (`VStack`, `HStack`, `ZStack`, `Grid`, `ScrollView`, lazy grids/stacks). They arrange children and own scroll/virtualization; they carry no interaction semantics beyond scrolling. |
| `0x20`–`0x2F` | **Semantic Control Nodes** | High-order interaction and input controls (`Button`, `TextField`, `Toggle`, `Slider`, `Stepper`, `Picker`, `DatePicker`, `ColorPicker`, `Menu`). They encapsulate intent, two-way bindings (`BINDING_ID`), accessibility traits, and local interaction physics (e.g. 120 FPS client-side thumb dragging). |

### Relationship to other specs

| File | Role |
|------|------|
| [OPCODE.md](./OPCODE.md) | Wire format: categories, commands, 16-byte opcode layout, ring/arena, value types |
| **PRIMITIVES.md** (this file) | Which **views/nodes** exist and their protocol IDs |
| [MODIFIERS.md](./MODIFIERS.md) | Which **modifiers** (protocol properties) exist and how they encode |
| [EVENTS.md](./EVENTS.md) | Which **core events** (raw inputs) exist and how they encode |
| [PROXY.md](./PROXY.md) | How a **proxy view** composes a subtree served by another Pathland server |
| [CONFORMANCE.md](./CONFORMANCE.md) | Golden byte vectors |

> **Implementation status** is tracked per implementing project (a `status.md`
> in each protocol crate/library — `pathland-core`, `pathland-render-gtk`,
> `pathland-render-html`, the Java libraries), **not** in
> this specification. This document defines the protocol contract only.

> **Enum-valued properties** (marked `ENUM` in the tables below) are carried on
> the wire with the `F32` value type, holding the numeric enum code as an f32
> bit pattern (see [OPCODE.md](./OPCODE.md#value-types)). The codes are listed
> in [MODIFIERS.md](./MODIFIERS.md#appendix-enumerated-values).

### Non-negotiables (recap)

- Views are **declarative structure + constraint properties**, never positions.
  The engine emits `WHAT` (VStack, HStack, Text, …), never `WHERE`.
- Renderers are **stateless**: they map the opcode stream onto native elements
  and lay those elements out with their native layout engine. A renderer MAY
  retain its rendered-output tree for drawing, hit-testing, and event routing —
  this is a cache of its own output, not application state.
- **Native elements everywhere**: each primitive maps to the platform's native
  element (a stack → the platform's native stack; text → the platform's native
  text element); semantic controls → native OS controls in Native Token Mode
  (below). Never a generic canvas unless a platform has no native equivalent.

---

## Architectural Rules

### 1. Core Structural Classification

Each node belongs to exactly one of the three categories above. The category
determines renderer responsibilities:

- **Primitive Drawing Nodes** hold no interaction state. The server sends the
  full visual description; the renderer measures and paints. If a primitive has
  no native equivalent (e.g. `Path`), the renderer may paint it directly — this
  is the one case where canvas-style painting is permitted.
- **Semantic Control Nodes** carry intent + two-way bindings (`BINDING_ID`),
  accessibility traits, and local interaction physics. Their *visual chrome* is
  delegated per the Dual-Mode rules below; their *interaction semantics* are
  always renderer-owned and reported as raw events.

### 2. Dual-Mode Rendering Pipeline & Platform Delegation

Every semantic control node renders in **one of two modes**, decided by whether
the node has a child layout tree:

#### Native Token Mode (Leaf Control)

When a semantic control node has **no child layout tree** (`childrenIds` is
empty), the client platform **MUST delegate rendering entirely to its native OS
control** — `Button`, `TextField`/`SecureField`, `Toggle`, `Slider`, `Stepper`,
`DatePicker`, `ColorPicker`, `Picker`, and `Menu` each map to the platform's
native control (the concrete widget per renderer lives in that renderer's
`status.md`).

**System style modifiers act as visual style tokens** — they force the platform
to switch native control variants **without emitting child nodes over the
wire**. Example: `TOGGLE_STYLE = CHECKBOX` renders `Toggle` (0x24) as a native
checkbox; `TOGGLE_STYLE = SWITCH` (default) as a native switch; `TOGGLE_STYLE =
BUTTON` as a toggle button.

#### Composite Override Mode (Container Control)

When a semantic control **contains child nodes** (or a custom style body is
defined on the server), the client platform **MUST**:

1. **Suppress** its default native control visuals (the OS control chrome).
2. **Render the custom view tree** sent by the server (the composite body).
3. **Wrap that layout tree** with the native touch/click gestures, focus
   states, and event handlers that give the control its semantics.

The control keeps its interaction semantics (events, two-way bindings,
accessibility) even though its chrome is custom. Example: a `Button` with an
`HStack` child (icon + text) renders the `HStack` and wraps it with a native
click/press gesture that emits the button's events.

#### Leaf Property Fallbacks

If a control (e.g. `Button` 0x20) arrives with an **empty `childrenIds` list**,
renderers **MUST** check for direct string properties (the node's text content
set via `SET_TEXT`, or the `LABEL` 0x200A property for controls that define one)
before falling back to rendering an empty platform control shell. An empty shell
is a last resort, never the primary path.

### 3. Transport-Aware Event Guards

Renderers **MUST** implement event guards to prevent network noise. User
interactions — taps, text changes, drags, value edits — **MUST NEVER** emit
outbound event opcodes unless the target node explicitly declared intent:

- it set the relevant `EVENT_LISTENERS` (0x2005) bits, **or**
- it is a value-bearing control reporting by component type (see
  [EVENTS.md](./EVENTS.md)), **or**
- it carries a bound callback property: `ACTION_ID` (0x2016) or `BINDING_ID`
  (0x2017).

An interaction that matches none of these is dropped at the renderer — it is
never serialized to the event ring or a network batch.

---

## Definitive Opcode Mapping Range

Component types are `u16` in `TREE::CREATE_NODE`. The ranges below are aligned
with SwiftUI's view categories and are the **single authoritative allocation**.

### A. Primitive Drawing & Visual Nodes (`0x01`–`0x0F`)

| ID | Component | Notes |
| ---- | ----------- | ------- |
| `0x01` | `TEXT` | Standard styled text display |
| `0x02` | `IMAGE` | Raster, vector, or system icon asset (SF Symbols, material icons) |
| `0x03` | `COLOR` | Solid color / layout-filling background view (new node; formerly a property value only) |
| `0x04` | `SHAPE` | Vector geometries via `SHAPE_KIND` (`Rectangle`, `Circle`, `Capsule`, `Path`, …) |
| `0x05` | `DIVIDER` | Axis-aligned separator line |
| `0x06` | `SPACER` | Flexible expanding layout filler |
| `0x07` | `PROGRESS_VIEW` | Activity indicator / determinate progress |
| `0x08` | `GAUGE` | Range meter against a scale |
| `0x0A` | `VIDEO` | Video playback surface — renders a `MEDIA_CONTROLLER`'s video output (`MEDIA_CONTROLLER_ID`) |
| `0x0B` | `ICON` | Renderer-native symbol for a canonical name (`ICON_NAME`, spec/ICONS.md) |
| `0x0C`–`0x0F` | — | Future drawing/visual nodes |

### B. Layout & Container Primitives (`0x10`–`0x1F`)

| ID | Component | Notes |
| ---- | ----------- | ------- |
| `0x10` | `VSTACK` | Vertical flex stack layout |
| `0x11` | `HSTACK` | Horizontal flex stack layout |
| `0x12` | `ZSTACK` | Depth-overlapping layer stack layout |
| `0x13` | `GRID` | Static 2D matrix grid (eagerly rendered, aligned rows & columns) |
| `0x14` | `SCROLLVIEW` | Scrollable content container |
| `0x15` | `LAZY_VGRID` | Virtualized vertical grid container (windowed rendering for large datasets) |
| `0x16` | `LAZY_HGRID` | Virtualized horizontal grid container |
| `0x17` | `VIEW_THAT_FITS` | **Fit slot** — renders its single (currently-selected) child; the renderer measures its own allocated width against the `FIT_QUERY` threshold list and only the selected child is transmitted (see below) |
| `0x18`–`0x1A` | — | Formerly `List`/`NavigationStack`/`NavigationSplitView` (composites, removed) — never reused |
| `0x1B` | `LAZY_VSTACK` | Virtualized vertical stack |
| `0x1C` | `LAZY_HSTACK` | Virtualized horizontal stack |
| `0x1D` | `GRID_ROW` | Explicit row grouping for `GRID` (planned): a grid child whose children are one row's cells — the SwiftUI `GridRow` authoring surface |
| `0x1E` | `PROXY_VIEW` | **Proxy view** — a transparent single-child container whose child subtree is served by **another** Pathland server; the proxying server remaps the foreign subtree's node ids into a disjoint high range and routes its events back to the origin (see [PROXY.md](./PROXY.md)) |
| `0x1F` | — | Future layout/container nodes |

### C. Semantic Control Nodes (`0x20`–`0x2F`)

| ID | Component | Notes |
| ---- | ----------- | ------- |
| `0x20` | `BUTTON` | Action trigger control |
| `0x21` | `TEXT_FIELD` / `SECURE_FIELD` | Single-line text input (`IS_SECURE` token for secure variant) |
| `0x22` | `TEXT_EDITOR` | Multi-line text editing area (new) |
| `0x23` | — | Future semantic control |
| `0x24` | `TOGGLE` | Boolean switch, checkbox, or button control (`TOGGLE_STYLE`) |
| `0x25` | `SLIDER` | Continuous or stepped numeric range control |
| `0x26` | `STEPPER` | Discrete increment/decrement control |
| `0x27` | `DATE_PICKER` | Date & time selection modal/popover control |
| `0x28` | `PICKER` | Selection control (segment, dropdown menu, or wheel) |
| `0x29` | `MENU` | Contextual action trigger + popover container |
| `0x2A` | `COLOR_PICKER` | Native system color picker control |
| `0x2B`–`0x2F` | — | Future semantic controls |

### D. Non-visual / resource nodes (`0x30`–`0x3F`)

Nodes that exist in the retained tree but are **layout-transparent** and render
**no** native element. They carry a resource or a control surface for other
nodes to reference.

| ID | Component | Notes |
| ---- | ----------- | ------- |
| `0x30` | `MEDIA_CONTROLLER` | **Media controller** — a non-visual node that owns a media resource and its transport state; a `VIDEO` surface references it (see [MEDIA.md](./MEDIA.md)) |
| `0x31`–`0x3F` | — | Future non-visual/resource nodes |

### Utility & custom

| ID | Component | Notes |
| ---- | ----------- | ------- |
| `0x7F` | `COMMENT` | Opaque/debug node; renderers ignore it (no native element) |
| `0x0100`–`0xFFFF` | — | Application/custom component types |

### Composite views (not primitives)

These SwiftUI views are **not** protocol primitives. Applications compose them
from the primitives in this file, so no component IDs are allocated:

| SwiftUI view | Composition |
|--------------|-------------|
| `List` | `ScrollView` + `LazyVStack` (or eager `VStack`) of rows; the DSL sets `ROLE=LIST` on the row container and `ROLE=LIST_ITEM` + `SELECTED` per row. Row chrome comes from the environment-scoped `ListStyle` (spec/DSL.md §5.7); no protocol component or list-widget mapping is implied. Keyboard navigation is app-composed at the protocol level: the selector container declares `FOCUS`/`KEY_DOWN`, handles arrows, and keeps focus with `META::SET_FOCUS` (ADR-0018/ADR-0024); option rows are list items with `STATE=SELECTED`. The JVM DSL packages this as `LazySelection` on any lazy stack/grid. Multi-select is deferred. |
| `NavigationStack` | app-held navigation state emitting the current destination into a stable `Group` slot (a reactive component slot, [DSL.md §3.4](./DSL.md#34-structural-reactivity-reactive-bodies--slots)); the slot's child swaps on route change, producing `TREE` deltas |
| `NavigationSplitView` | `HStack` (sidebar + detail) |
| `Label` | `HStack` + `IMAGE` (or `ICON`) + `TEXT` |

**Native list widgets.** Because `List` is a composite, renderers map it onto
their ordinary scroll/stack primitives, not `SwiftUI.List`, `GtkListBox`, or
`QListView`. The web renderer's `ROLE` mapping still produces semantic
`<ul>`/`<li>` elements; a host-native list widget would require a future
protocol component and its own ADR.

---

## A. Primitive Drawing & Visual Nodes

### Text — `TEXT` 0x01

A run of styled text. The server dictates content and style; the client measures
and renders.

- **Protocol**: a leaf node; content via `PARAMETER::SET_TEXT` or a bound signal.
  Rich content (range-scoped style runs + links) uses
  `PARAMETER::SET_ATTRIBUTED_TEXT`; its plain text is the fallback for renderers
  without rich-text support (see [OPCODE.md](./OPCODE.md#attributed-text-payload-set_attributed_text)).
- **Properties**: `LINE_LIMIT` (0x000B, U32), `TEXT_ALIGNMENT` (0x000C, enum
  code), `TRUNCATION_MODE` (0x000D, enum code), plus all text-formatting and
  appearance modifiers from [MODIFIERS.md](./MODIFIERS.md).
- **Content fitting**: an unconstrained Text is a single line at its natural
  width; a constrained width (Fixed `WIDTH`) wraps at word boundaries;
  `LINE_LIMIT` clamps the line count with a tail ellipsis; `TRUNCATION_MODE`
  positions that ellipsis under a clamp; `CLIPS_TO_BOUNDS` clips the Text to its
  bounds box. Full contract: [LAYOUT.md](./LAYOUT.md#content-fitting-truncation--clipping).
- **Events**: none by default; any listener via `EVENT_LISTENERS`.
- **Font handling**: client-owned — the renderer resolves `FONT_FAMILY` /
  `FONT_*` to its native text system.

### Image — `IMAGE` 0x02

A static image or icon asset. Asset loading is client-owned.

- **Protocol**: a leaf node; source via `IMAGE_SOURCE` (0x1002, STRING: a
  resource name, file path, or absolute URL).
- **Properties**: `IMAGE_SOURCE`, `CONTENT_MODE` (0x001C, enum `Fit`=0 /
  `Fill`=1), size modifiers, `OPACITY`, `CLIPS_TO_BOUNDS`.
- **Events**: none by default.
- **Note (SwiftUI `AsyncImage`)**: remote/async loading is **not a separate
  primitive** — it is `IMAGE` with `IMAGE_SOURCE` set to an absolute URL; the
  renderer loads asynchronously and re-issues `SET_PROPERTY(IMAGE_SOURCE)` if
  the source changes.

### Icon — `ICON` 0x0B

A **renderer-native symbol** for a canonical semantic name — unlike `IMAGE`,
which loads an asset, an icon is a *word* the renderer maps onto its native
icon set (spec/ICONS.md).

- **Protocol**: a leaf node; the symbol via `ICON_NAME` (0x1038, STRING: the
  canonical name). The application owns the intent; the renderer owns the glyph.
- **Properties**: `ICON_NAME`, `COLOR`/`foregroundStyle` (tint), `FONT_SIZE`
  (size — after SwiftUI's font-based symbol sizing), size modifiers,
  `OPACITY`, `LABEL` (accessibility).
- **Events**: none by default.
- **Fallback**: an unknown canonical name (a name the vocabulary has not
  allocated) resolves to a renderer-owned placeholder (spec/ICONS.md).

### Video — `VIDEO` 0x0A

A **video media surface**: a view that references a
[`MEDIA_CONTROLLER`](#media-controller--media_controller-0x30) and renders that
playback's **video output** in its own box. It owns the box, the content mode,
and the controls; the playback belongs to the controller ([MEDIA.md](./MEDIA.md)).
(Audio has no view of its own — an audio playback is a controller plus the
application's own control views, [MEDIA.md](./MEDIA.md).)

- **Protocol**: a leaf node by default; references its playback with
  `MEDIA_CONTROLLER_ID` (0x103A) and carries **no source of its own** (the source
  lives on the controller as `MEDIA_SOURCE`). A custom `VideoStyle` supplies
  app-driven control children.
- **Properties**: `MEDIA_CONTROLLER_ID`, `CONTENT_MODE` (`Fit`/`Fill`), size and
  style modifiers.
- **Events**: none on the surface; the `MEDIA_*` family reports against the
  **controller** id.
- **Note**: a poster/preview frame is a planned draft (`POSTER_SOURCE`, on the
  surface); a video plays fine without one.

### Media Controller — `MEDIA_CONTROLLER` 0x30

A **media controller**: a **non-visual** node that owns a media resource and its
transport state, so playback survives structural changes and can be controlled
from several places at once. A `VIDEO` surface **references** it by id
(`MEDIA_CONTROLLER_ID`) — the relationship is a reference, not a parent/child
edge; a controller has no children of its own. An audio playback is a controller
with **no** media view, controlled by the application's own views.

- **Protocol**: a leaf node carrying `MEDIA_SOURCE` (0x103B, STRING asset
  reference) and the transport commands — `PLAYBACK_STATE` (0x1035, U32 0/1),
  `MEDIA_POSITION` (0x1036, F32 seconds; a change seeks), `MEDIA_VOLUME`
  (0x1037, F32 0..1), `MEDIA_MUTED` (0x103C, U8), `MEDIA_LOOP` (0x103D, U8),
  `MEDIA_RATE` (0x103E, F32). It is created/deleted like any node, so it
  participates in the structural diff, full-snapshot (`META::RESYNC`), and
  proxy-id remapping with no media-specific machinery.
- **Layout**: **layout-transparent** — no native element, no box, no space, no
  spacing contribution (like `COMMENT` and the `PROXY_VIEW` passthrough,
  [LAYOUT.md](./LAYOUT.md)). Place it for **lifetime stability** (outside any
  swapping branch such as a `VIEW_THAT_FITS` slot), not for layout.
- **Events**: the `MEDIA_*` family targets the controller id, gated by the
  transport properties bound on it (see [EVENTS.md](./EVENTS.md#media)).
- **Independence**: attaching/detaching a `VIDEO` surface never starts, stops,
  seeks, or re-loads playback; a controller with zero media views keeps playing.
  One controller = one playback, shared by every surface that references it.
- **Kind**: kind-agnostic. A controller referenced by a `VIDEO` surface renders
  video; otherwise the playback is audio (presented by the application's own
  views, never by the protocol).

The full contract — the model, the swap rules, the guards, and the renderer
obligations — is specified in [MEDIA.md](./MEDIA.md).

### Color — `COLOR` 0x03

`Color` mirrors SwiftUI's **dual identity**: it is both a **View** and a
**Data Type** — and it is **never a modifier**.

- **As a View**: a solid-color visual element. It is **layout-greedy** —
  it expands to fill all available space offered by its parent container
  unless explicitly constrained (e.g. by a `.frame`/size modifier). Its color
  is the `COLOR` property (0x100A, packed `0xAARRGGBB`, sRGB).
- **As a Data Type**: a `Color` value is passed *into* style-taking modifiers
  (`.foregroundStyle(_:)`, `.background(_:)`, `.border(_:)`, `.tint(_:)`), and
  can be used anywhere a visual fill/style is expected.
- **Constraint**: there is **no** `.color()` modifier, and `.foregroundColor(_:)`
  is deprecated — all foreground styling uses `.foregroundStyle(_:)`.
- **Parser/generator rule**: treat `Color` as a **View** when it is a structural
  node in the UI tree; treat it as a **Value** when it appears in a modifier's
  parameter list.
- **Events**: none by default.
- **Note**: `Color` is also a **property value** (`COLOR`,
  `BACKGROUND_COLOR`, `BORDER_COLOR`, `TINT`) — the node exists for when a
  color is a first-class view (backgrounds, fills, spacers).

### Shape — `SHAPE` 0x04

A vector geometry. The shape kind is data (`SHAPE_KIND`), never a visual rule —
the renderer owns the actual drawing.

- **Protocol**: a leaf node with `SHAPE_KIND` (0x0006, enum): `Circle`=0,
  `Rectangle`=1, `RoundedRectangle`=2, `Capsule`=3, `Ellipse`=4, `Path`=5.
- **Properties**: fill = `COLOR`/`BACKGROUND_COLOR`; stroke = `BORDER_WIDTH`,
  `BORDER_COLOR`, `BORDER_RADIUS` (RoundedRectangle corner), `BORDER_EDGES`;
  size = `WIDTH`/`HEIGHT`.
- **Events**: none by default.

### Divider — `DIVIDER` 0x05

An axis-aligned 1px separator line.

- **Protocol**: a leaf node; orientation implied by the parent stack axis.
- **Properties**: `COLOR` (0x100A), `BORDER_WIDTH` (0x1003) — line thickness.
- **Events**: none.
- **Layout-greedy on the cross axis** (fills the stack's available cross size,
  SwiftUI-style) — see LAYOUT.md; an explicit `WIDTH`/`HEIGHT` overrides it.

### Spacer — `SPACER` 0x06

A flexible expanding layout filler.

- **Protocol**: a leaf node with no properties; expands to the remaining main
  axis space.
- **Events**: none.

### ProgressView — `PROGRESS_VIEW` 0x07

Determinate progress or an activity indicator.

- **Protocol**: a leaf node. Determinate: `PROGRESS` (0x200E, F32 0.0–1.0, or
  0.0–`MAX_VALUE` if set). Indeterminate: `IS_INDETERMINATE` (0x200F, U8 1) —
  the renderer animates a native activity indicator.
- **Events**: none.

### Gauge — `GAUGE` 0x08

A value shown against a scale (SwiftUI `Gauge`).

- **Protocol**: a leaf node with `VALUE` (0x2006), `MIN_VALUE` (0x2007),
  `MAX_VALUE` (0x2008). The gauge style (linear/circular) is renderer/token-owned.
- **Events**: none (read-only; an interactive gauge is a `Slider` 0x25).

---

## B. Layout & Container Primitives

Layout primitives arrange children. They carry `SPACING` (0x0001),
`ALIGNMENT` (0x0002), and `CONTENT_MARGINS` (0x0005), plus layout modifiers from
[MODIFIERS.md](./MODIFIERS.md#1-layout). Renderers map them to their native
layout primitives.

### The stack layout model

`VStack`/`HStack` (and the lazy stacks) follow the **SwiftUI / Jetpack Compose
layout model**: a stack *proposes* a size to each child, the child reports its
own size, and the stack *places* it. The protocol transmits **intent** — size
kinds and alignment — never geometry; the renderer resolves the proposal with
its native layout engine. The full allocation contract is
[LAYOUT.md](./LAYOUT.md); the essentials:

**Size kinds.** Each `WIDTH`/`HEIGHT` is one of three kinds (LAYOUT.md §size
model):

| Kind | Wire value | Meaning |
|------|-----------|---------|
| **Fixed** | finite `F32` | exactly that many points |
| **Fill** | `-1` | expand to available space |
| **Hug** | `-2` / absent | natural size |

**Main vs cross axis.** The **main axis** is the stack's layout direction
(VStack = vertical, HStack = horizontal); the other is the **cross axis**.

**Main-axis allocation.** A child is Fixed (exact box), Fill (expands), or Hug
(natural). **Leftover main-axis space goes only to `Fill` children** (and to
`Spacer`, which is Fill by nature); a stack with no Fill child leaves the
leftover empty at the end. Every other child is packed from the start.

**Cross-axis allocation.** A child keeps its own size on the cross axis and is
**positioned** by `ALIGNMENT` — position-only, it never resizes. A stack reads a
**single axis** of the 2D position code (see the [ZStack alignment
table](#zstack--zstack-0x12)): a `VStack` reads the horizontal component
(`0/1/2` = leading/center/trailing), an `HStack` the vertical (`0/1/2` =
top/center/bottom). The default is the start position (Compose `Column` defaults
`Alignment.Start`, `Row` defaults `Alignment.Top`; SwiftUI's stack default is
`.center` — a per-framework difference, all three are expressible with an
explicit `ALIGNMENT`). Only a **`Fill`-sized child** stretches to the stack's
cross size.

**Fill propagation.** A Hug-sized stack that contains a **`Fill`-sized child or
`Spacer` on an axis is itself `Fill`-sized on that axis** — the child's
expansion propagates to the stack, which then fills its parent's proposal on
that axis. This matches both reference frameworks:

- SwiftUI `VStack { Button().frame(maxWidth: .infinity) }` fills the width.
- Compose `Column { Box(Modifier.fillMaxWidth()) }` fills the width.
- `VStack { Spacer() }` fills the proposed height.

A full-width row is therefore expressed as a `Fill`-width child (or `Spacer`)
inside the stack, never by stretching the stack itself.

**Spacing.** `SPACING` is a fixed gap between **adjacent** children (never
before the first or after the last), clamped to ≥ 0. It matches SwiftUI
`VStack(spacing:)` and Compose `Arrangement.spacedBy(...)`. Leftover space is
distributed by `Fill` children / `Spacer`, never by the gap.

**Insets.** `CONTENT_MARGINS` is the stack's uniform content inset
(equivalently, `PADDING` on the stack). Both compose; when both are present on
the same node, precedence is per-edge `PADDING_*` > `PADDING` >
`CONTENT_MARGINS`.

**Overflow.** A Fixed box **constrains layout but does not clip**: content that
exceeds the box is drawn outside it unless `CLIPS_TO_BOUNDS` clips it (SwiftUI
`.clipped()` parity). A stack inside a `SCROLLVIEW` scrolls instead.

### VStack — `VSTACK` 0x10

Vertical flex stack. **Properties**: `SPACING`, `ALIGNMENT` (enum: `Leading`=0,
`Center`=1, `Trailing`=2, `Fill`=3), `CONTENT_MARGINS`.

**Layout & sizing**

- **Main axis (vertical)**: children are allocated per the stack model —
  Fixed exact, Fill expands (leftover only to `Fill`/`Spacer`), Hug natural. A
  Hug VStack's height is the sum of its children's heights plus `SPACING`
  between them.
- **Cross axis (horizontal)**: children keep their own width (a Fixed box, or a
  Hug natural width); `Fill`-width children stretch to the stack's width. Narrow
  children are positioned per `ALIGNMENT` (default Leading/Start).
- **Own size**: Hug by default (height = content + spacing; width = widest
  child). A Fixed `WIDTH`/`HEIGHT` makes the box exact; a `Fill` axis — or fill
  propagation — expands to the parent's proposal. A `Fill`-width child makes
  the stack full-width; a `Fill`-height child makes it full-height.
- **Edge cases**: negative `SPACING` → 0; no Fill child + leftover → empty at
  the end; a Fixed-width child narrower than the stack keeps its exact box and
  is aligned; a `Fill` child in a Hug stack propagates (fills the parent's
  proposal); root stacks are typically `Fill`
  (`.modifiers(frame(f -> f.width(FILL).height(FILL)))`).

### HStack — `HSTACK` 0x11

Horizontal flex stack. Same properties as `VStack`, mirrored:

- **Main axis (horizontal)**: children per the stack model — Fixed exact, Fill
  expands (leftover only to `Fill`/`Spacer`), Hug natural. A Hug HStack's width
  is the sum of its children's widths plus `SPACING`.
- **Cross axis (vertical)**: children keep their own height (Fixed or Hug);
  `Fill`-height children stretch. Positioned per `ALIGNMENT` (default
  Leading/Start; Compose `Row` defaults to `Top`, SwiftUI's HStack to `.center`).
- **Own size**: Hug by default (width = content + spacing; height = tallest
  child); a Fixed box exact; `Fill`/propagation expands.
- **Edge cases**: as VStack.

### ZStack — `ZSTACK` 0x12

Depth-overlapping layer stack: children are drawn in depth order — **child index =
draw order**, later = on top. An explicit `Z_INDEX` overrides that order: a
higher value draws **on top of** lower values, and equal values tie-break by
child index (SwiftUI `.zIndex(_:)` parity). **Properties**: `ALIGNMENT` (enum:
`Leading`=0, `Center`=1, `Trailing`=2, `Fill`=3), plus layout modifiers (Fixed/Fill
`WIDTH`/`HEIGHT`, `PADDING`, `CONTENT_MARGINS` as an inset). **No `SPACING`** —
children occupy the same box by design; there is no gap between them.

**Layout & sizing** (SwiftUI `ZStack` / Compose `Box` semantics)

- **Overlay allocation**: unlike a flex stack, children do **not** add to each
  other along an axis — they share one box. Each child keeps its own size (a
  Fixed box, or a Hug natural size) and is **positioned** by `ALIGNMENT` on
  **both axes**; only a **`Fill`-sized child** stretches to the stack's size.
- **Own size**: the stack **hugs to its largest child** by default — on each
  axis its size is the **maximum** of its children's sizes, never the sum. A
  Fixed `WIDTH`/`HEIGHT` makes the box exact; a `Fill` axis — or fill
  propagation (a `Fill` child on an axis makes the Hug stack `Fill` on that
  axis, see the stack layout model above) — expands to the parent's proposal.
  `ZStack { Color.red }` fills (Color is layout-greedy); `ZStack { Text("hi") }`
  hugs the text.
- **Alignment**: `ALIGNMENT` positions each child on **both** axes with a
  **2D position code** (SwiftUI `Alignment` / Compose `Alignment` parity) — the
  code's horizontal and vertical components place the child within the stack's
  box. Position-only: it never resizes a child.

  | code | horizontal | vertical | meaning |
  |------|------------|----------|---------|
  | `0` | start | start | top-leading |
  | `1` | center | center | centered |
  | `2` | end | end | bottom-trailing |
  | `3` | center | start | top-center |
  | `4` | center | end | bottom-center |
  | `5` | start | center | center-leading |
  | `6` | end | center | center-trailing |
  | `7` | end | start | top-trailing |
  | `8` | start | end | bottom-leading |

  `0`/absent is the default (top-leading, Compose `TopStart` parity; SwiftUI
  `ZStack` defaults to `.center`). A **stack** (`VStack`/`HStack`) reads a
  **single axis** of the same code — the `VStack` cross-axis is horizontal
  (`0/1/2` = leading/center/trailing), the `HStack` cross-axis vertical
  (`0/1/2` = top/center/bottom).
- **Overflow**: a Fixed box constrains layout but does not clip — content that
  exceeds it is drawn outside the box unless `CLIPS_TO_BOUNDS` clips it
  (SwiftUI `.clipped()` parity).
- **Edge cases**: the first child is **not** a special "background" — it follows
  the same size model (a Fixed first child keeps its exact box; a `Fill` one
  stretches); draw order is child index, with an explicit `Z_INDEX` overriding it
  (higher = on top, equal → child index); a `Fill` child in a Hug ZStack
  propagates (fills the parent's proposal).

### Grid — `GRID` 0x13

Static 2D matrix grid, eagerly rendered with aligned rows & columns. Children
are cells, **row-major in insertion order** — child *i* occupies the cell at
`(row = i / columns, column = i % columns)`. **Properties**: `ALIGNMENT` (a 2D
position code applied per-cell, like `ZStack` — the [ZStack alignment
table](#zstack--zstack-0x12)), `SPACING`
(uniform row + column gap), `GRID_COLUMNS` (column count), `GRID_ROWS` (row
count), plus layout modifiers (`WIDTH`/`HEIGHT` frames — the grid's box, never a
count — `PADDING`/`CONTENT_MARGINS` as an inset).

#### The grid layout model

`GRID` (and the lazy grids) follow the **SwiftUI / Jetpack Compose grid model**:
a grid *proposes* a size to each cell, the cell reports its own size, and the
grid *places* it at its track intersection. Unlike a stack, a grid has no main
axis — its two track axes (columns × rows) follow the size model
[above](#the-stack-layout-model) independently, with two differences:

**Cell counts.** `GRID_COLUMNS` (`0x001E`) is the **column count** and
`GRID_ROWS` (`0x001F`) the **row count**. A **Fixed** value pins that count;
**`FILL` or absent means auto-fit** — the grid derives the count from the number
of cells and the available space (Compose `GridCells.Fixed(N)` vs `Adaptive`;
SwiftUI `LazyVGrid(columns:)` / `LazyHGrid(rows:)`). They are **constructor
properties** (never chainable modifiers) and are **never pixel sizes**.

**Tracks.** On a **fixed-count** axis the tracks are **equal `1fr` fractions**
of the grid's size on that axis (`repeat(N, 1fr)` in CSS, Compose
`GridCells.Fixed`, SwiftUI `.flexible()` columns): every track gets the same
share. A Hug grid on that axis sizes the tracks to the content instead (each
track as large as its widest/tallest cell) and hugs to the content + `SPACING`.
The **auto** axis always sizes tracks to the content — each row/column is
exactly as large as its cells need.

**Per-track sizes (`GRID_TRACKS`).** For per-track control a grid may carry a
**`GRID_TRACKS`** (`0x0020`, STRING) constructor property — a comma-separated
track list, one entry per track on the fixed-count axis, **taking precedence**
over `GRID_COLUMNS`/`GRID_ROWS` (a bare count is the `N`×`flexible` sugar). Each
entry is:

| Token | Meaning | CSS | Compose | SwiftUI |
|-------|---------|-----|---------|---------|
| `flex` | equal `1fr` share (the count's track) | `1fr` | `GridCells.Fixed` column | `.flexible()` |
| `fixed:<points>` | exactly `<points>` wide | `<points>px` | fixed dp column | `.fixed(_:)` |
| `adaptive:<points>` | auto-fit, at least `<points>` (fit as many as fit) | `minmax(<points>px,1fr)` | `GridCells.Adaptive(minSize)` | `.adaptive(minimum:)` |

The track list is **CSS-grid-native** — renderers whose native grid has no
per-track sizing equivalent (GTK `GtkGrid`) size tracks naturally instead
(renderer status, not a protocol contract).

**Spacing.** `SPACING` is a **uniform gap between tracks on both axes** — the
row gap and the column gap are the same value (Compose `Arrangement.spacedBy`,
CSS `gap`), clamped to ≥ 0, never before the first or after the last track.

**Per-cell allocation.** Each cell keeps its own size on both axes (a Fixed box,
or Hug content) and is **positioned** within its track by the grid's `ALIGNMENT`
(a **2D position code**, like `ZStack` — the [table
above](#zstack--zstack-0x12)) — e.g. `0`/absent = top-leading, `3` = top-center.
Position-only: it never resizes a cell. Only a **`Fill`-sized cell** (or a
greedy filler like `COLOR`) stretches to fill its track.

**Own size & edge cases.** A grid follows the universal size model: **Hug**
(content tracks + `SPACING`), a Fixed `WIDTH`/`HEIGHT` **box**, or **`Fill`**
(expands to the parent's proposal). `GRID_COLUMNS`/`GRID_ROWS` never size the
grid — they only set the track counts. A grid **never propagates** a `Fill` cell
up to a Hug parent — a `Fill` cell fills its own track, and the grid's own size
comes from its own frame. Negative `SPACING` → 0; a Fixed box constrains layout
but does not clip (`CLIPS_TO_BOUNDS` clips).

### GridRow — `GRID_ROW` 0x1D

An **explicit row grouping** for a `GRID` (the SwiftUI `GridRow` authoring
surface): a grid's children are **cells or `GRID_ROW`s**, and a `GRID_ROW`'s
children are the cells of **one row**. It lets the author control row layout
directly instead of relying on row-major index flow.

- **Row placement.** A `GRID_ROW` always starts a new row: its children are
  placed left-to-right in that row starting at column 0, then the row advances.
  **Bare cells** (direct `GRID` children) auto-flow row-major, advancing to the
  next row after `GRID_COLUMNS` cells (or auto, below).
- **Column count.** The equal-`1fr` track count is `GRID_COLUMNS` when set;
  otherwise the **widest row** (a `GRID_ROW` or a bare-cell run) defines it. A
  short row leaves its trailing columns **empty** — a cell never pulls the next
  row's cells forward.
- **Structure.** A `GRID_ROW` is structural only: it renders nothing outside a
  `GRID` (like `COMMENT`), and renderers flatten its cells into the grid's rows.
  Its own `ALIGNMENT`/`SPACING`/size properties are ignored.
- **Example.** `Grid { GridRow { A; B }; GridRow { C; D }; E }` lays out row 0 =
  `A B`, row 1 = `C D`, row 2 = `E` (auto-flowing to the next row after the two
  columns defined by the widest row).

### ScrollView — `SCROLLVIEW` 0x14

A scrollable content container. **Layout-greedy on its scroll axis** — it fills
the available space on that axis so the content can scroll; on the **cross axis**
it **hugs its content** by default (it shrinks to fit the content, SwiftUI
`ScrollView` semantics). An explicit `WIDTH`/`HEIGHT` overrides either behavior
(LAYOUT.md §layout-greedy primitives). A finite `MAX_WIDTH`/`MAX_HEIGHT` caps
the greedy scroll-axis size and any cross-axis fill propagation
(LAYOUT.md §frame bounds); the capped viewport is positioned by the parent's
`ALIGNMENT`.

**Properties**: `SCROLL_AXIS` (0x0021, F32 enum: `Vertical`=0 — the default when
absent, `Horizontal`=1) selects the scroll axis; plus layout modifiers
(Fixed/Fill frames, `PADDING`/`CONTENT_MARGINS` as an inset).

**Content.** The **first child** is the content; a scroll view carries a single
content subtree (typically a stack), matching SwiftUI/Compose's single-content
contract. The content is measured with an **unbounded proposal on the scroll
axis** — it may grow beyond the viewport (that is what scrolls) — and a
**bounded proposal on the cross axis** (the viewport's cross size). **Fill
propagation applies on the cross axis**: a `Fill`-width child of the content
stack (`.frame(maxWidth: .infinity)` in SwiftUI) is itself `Fill`-sized and
fills the viewport on that axis — so a full-width scroll row is authored as a
`Fill`-width child, never by stretching the content or the viewport. Content
with no `Fill` child keeps its natural cross size, and the viewport hugs/shrinks
to fit it. The **viewport** is the scroll view's allocated box; a Hug
`WIDTH`/`HEIGHT` — or a Hug parent proposal on an axis — sizes the viewport to
the content's natural size on that axis (the viewport fits the content, so that
axis does not scroll).

**Overflow.** A scroll view scrolls its content rather than clipping it — the
viewport clips by virtue of scrolling; `CLIPS_TO_BOUNDS` on the scroll view has
no further effect on the content.

**Events.** With the `SCROLL` listener bit (bit 8) the renderer reports the
content offset in logical points via `EVENT::SCROLL`; with `WHEEL` (bit 9) it
reports wheel/trackpad deltas via `EVENT::WHEEL` (both draft — see
[EVENTS.md](./EVENTS.md)).

### LazyVGrid — `LAZY_VGRID` 0x15

A **virtualized vertical grid**. With no window properties it allocates and
realizes exactly like `GRID` (row-major cells, `GRID_COLUMNS`/`GRID_TRACKS`
tracks, uniform `SPACING` gap, per-cell alignment, hug-to-content own size).
With a window it is a **row window**: `ITEM_COUNT` is the total row count,
`ITEM_EXTENT` the row height, and `FIRST_ITEM_INDEX` the first visible row. The
application emits the cells of the visible rows in row-major order; the grid
occupies the full virtual main-axis extent
`ITEM_COUNT*ITEM_EXTENT + max(0, ITEM_COUNT-1)*SPACING`, and the renderer reports
`VISIBLE_RANGE` in rows. The window contract is the same as
[`LAZY_VSTACK`](#lazyvstack--lazy_vstack-0x1b), with a grid unit of one row.
Typically nested inside a `SCROLLVIEW`.

### LazyHGrid — `LAZY_HGRID` 0x16

A **virtualized horizontal grid**; the flipped-axis form of `LAZY_VGRID`.
With no window properties it allocates and realizes like `GRID` mirrored
(column-major cells, `GRID_ROWS`/`GRID_TRACKS`, uniform `SPACING` gap, per-cell
alignment). With a window it is a **column window**: `ITEM_COUNT` is the total
column count, `ITEM_EXTENT` the column width, and `FIRST_ITEM_INDEX` the first
visible column. The application emits the cells of the visible columns in
column-major order; the grid occupies the full virtual horizontal extent
`ITEM_COUNT*ITEM_EXTENT + max(0, ITEM_COUNT-1)*SPACING`, and the renderer
reports `VISIBLE_RANGE` in columns.

### LazyVStack — `LAZY_VSTACK` 0x1B

A **virtualized vertical stack**. With no window properties it allocates and
realizes exactly like `VStack` (same sizing, spacing, alignment, and fill
propagation). With a data-source window it carries:

| Property | Value | Type | Meaning |
|----------|-------|------|---------|
| `ITEM_COUNT` | `0x0022` | U32 | Total items in the virtual list |
| `ITEM_EXTENT` | `0x0023` | F32 | Uniform main-axis size of one item (logical points) |
| `FIRST_ITEM_INDEX` | `0x0024` | U32 | Absolute index of the first emitted child (default 0) |
| `ITEM_EXTENTS` | `0x0025` | LIST (F32) | Per-item main-axis extents of the emitted window (variable-height stacks) |
| `FIRST_ITEM_OFFSET` | `0x0026` | F32 | Main-axis offset of the first emitted item (prefix sum) |
| `TOTAL_EXTENT` | `0x0027` | F32 | Exact total main-axis content extent |

The data source is **app-owned**: the application emits only the visible items
and declares the total count. The renderer reports the visible index range with
`EVENT::VISIBLE_RANGE` (listener bit 10), and the application re-emits the
window. `ITEM_COUNT` and a positive `ITEM_EXTENT` together enable windowing; if
either is absent (or `ITEM_EXTENT` is not positive), the node is an eager
`VStack`.

**Layout.** The container occupies the full virtual main-axis extent
`ITEM_COUNT*ITEM_EXTENT + max(0, ITEM_COUNT-1)*SPACING`. Emitted child `j` is
absolute item `FIRST_ITEM_INDEX+j` and is placed at
`(FIRST_ITEM_INDEX+j)*(ITEM_EXTENT+SPACING)`; the child is constrained to
`ITEM_EXTENT` on the main axis. Cross-axis behavior, alignment, fill
propagation, and clipping are the `VStack` contract. The full contract is in
[LAYOUT.md §Virtual extent](./LAYOUT.md#virtual-extent-lazy-containers).

**Events.** A node with listener bit 10 (`VISIBLE_RANGE`) receives
`EVENT::VISIBLE_RANGE` with the first visible absolute index and the visible
count. See [EVENTS.md §Visible range](./EVENTS.md#visible-range).

### LazyHStack — `LAZY_HSTACK` 0x1C

The horizontal form of `LAZY_VSTACK`: same window properties, virtual extent,
and `VISIBLE_RANGE` reporting with the main axis horizontal (`ITEM_EXTENT` is a
width). Without window properties it is an eager `HStack`.

### ViewThatFits — `VIEW_THAT_FITS` 0x17

`ViewThatFits` is SwiftUI's adaptive container (choose the first candidate that
fits); SwiftUI's `sizeThatFits` is a measurement API, **not** this component.
The wire component is the fit slot described here.

A **fit slot**: it shows **one child at a time — the currently selected
candidate**. In the **live (delta) form** only that child is ever transmitted:
the app owns the candidates (their views never ride the wire) and transmits the
**fit query** (`FIT_QUERY`, LIST — the candidates' `minWidth` thresholds,
ascending) plus the selected child. In a **full-snapshot emission** (the web SSR
first document), every candidate is transmitted as a child — the renderer renders
all branches and the browser selects the matching one (see the visibility
contract below) so the first paint is already correct. The renderer measures its
**own allocated width** (the slot is size-taking — it stretches to its parent's
proposal, never hugs, so it always has a well-defined width) and selects the fit
**locally**:

> **Fit rule** — the selected index is `max{ i : thresholds[i] ≤ measured
> width }` (threshold 0 candidate always qualifies — the fallback); equal
> thresholds pick the **lower index**; before the first measure the app renders
> the threshold-0 candidate (index 0). The measurement is in **logical points**,
> so the pick is identical on every renderer given the same slot width.

The renderer reports its selection back with **`FIT_CHANGED`** ([EVENTS.md](./EVENTS.md))
— emitted **once after the first measure, and then only when the derived fit
index changes** (a band crossing). It never streams the raw size. The app reacts
by swapping the slot's child (a `TREE` delta pair); a selection that maps to the
already-shown view re-emits **zero** opcodes. After a **full-snapshot**
presentation (all candidates laid out), the first `FIT_CHANGED` is the signal
that collapses the slot back to the live single-selected-child form.

**Candidate identity (MUST).** The candidate **index `i`** is the candidate's
position in the **ascending `FIT_QUERY` table** (equal thresholds keep the app's
surface order). In a **full-snapshot emission** the slot's **child order MUST
equal `FIT_QUERY` order** — the child at position `i` is candidate `i`. The fit
rule, the `FIT_CHANGED` payload, and the CSS gate all use this one mapping. A
candidate declared first in the DSL but carrying a **higher** `minWidth` is
therefore **not** index 0.

**Full-snapshot visibility (MUST).** In a full-snapshot emission the renderer
MUST show **exactly one** candidate — the one at `index(w)` for the slot's own
allocated width `w` — with no JS:

- the slot's own width is the query context (each slot is measured
  independently);
- each candidate is gated behind a marker carrying its `FIT_QUERY` index;
- for every threshold `T_i` with `i ≥ 1` there is a **band** that, at
  `w ≥ T_i`, makes candidate `i` visible and **hides every candidate `j ≠ i`**;
  bands are emitted **ascending** so the highest matching band wins; no band
  exists for `T_0`;
- the per-candidate **default** (below the first band / no match) is candidate
  `0` visible, every other candidate hidden;
- **invariant**: exactly one candidate is visible at every width.

**Hydration collapse (MUST).** After the first `FIT_CHANGED` the app swaps the
slot to the live single-selected-child form (the unselected candidates leave as
`TREE` deltas) and the renderer removes the full-snapshot gating — the gate
markers, the query context, and the band rules — so no CSS gate remains; a
`FIT_CHANGED` that maps to the already-shown candidate re-emits **zero** opcodes.

The collapse is signalled by the **removal of a candidate** (a `TREE` `REMOVE_CHILD`
/`DELETE_NODE` on the slot), not by an arbitrary structural op. A **full-snapshot
emission replayed as opcodes** (e.g. `META::RESYNC`) therefore does **not** collapse
the slot: the renderer reuses its existing gate (the SSR gate markers + band rules)
and keeps showing the width-correct candidate. The app's retained tree stays in the
snapshot form until the first `FIT_CHANGED` downgrade actually removes a candidate.

The concrete web realization (CSS container + per-candidate gate wrappers +
`@container` band rules) is **renderer-owned** and described in
`lib/rust/crates/pathland-render-html/status.md`.

**Shared subtrees in a full snapshot (MUST).** When the same subtree is authored
inside more than one candidate, a full-snapshot emission materializes that subtree
**once per candidate** (each candidate renders its own retained nodes). Every copy
MUST receive a **distinct node id** — no id is reused between candidates, including
nodes with identity-stable semantics such as a media controller
([MEDIA.md](./MEDIA.md)). The frame's unique-node-id invariant
([OPCODE.md](./OPCODE.md#frame-lifecycle)) therefore holds across the whole slot.

Semantics:
- **Properties**: `FIT_QUERY` (`0x1039`, LIST).
- **Events**: `FIT_CHANGED` (`0x13`, host → guest) — reported fit index.
- **Children**: at most one in the live form; all candidates in a
  full-snapshot emission (the web SSR's first document), in `FIT_QUERY` order.
- **Renderer statelessness**: the measured width and derived index are layout
  output, not retained application state.

### ProxyView — `PROXY_VIEW` 0x1E

A **proxy view**: a transparent container whose child subtree is served by a
**different Pathland server**. It lets one app compose views from several
servers into a single unified document. The proxying server (the app that owns
the proxy node) connects to the origin server as a Pathland **host** (client),
receives the origin's subtree, and splices it into its own stream.

- **Protocol**: a container node with **exactly one** child in the live form —
  the origin subtree's root. The origin subtree's nodes are ordinary nodes of
  the same protocol; the proxying server has **remapped their node ids** into a
  disjoint high range so they never collide with the proxying app's own ids.
- **Layout**: a **transparent passthrough** container. It imposes no spacing or
  alignment of its own; it proposes its own allocated size to its single child
  and, unless the app constrains it (`frame`/size modifiers), sizes to that
  child. Renderers render it as a plain container (a box/`div`) — there is no
  proxy-specific native element.
- **Events**: raw events whose target id falls in a proxy's remapped range are
  the origin server's; the proxying server forwards them (id remapped back) to
  the origin over the origin connection rather than dispatching them locally.
- **Ownership**: the proxy node belongs to the proxying app's retained tree; the
  child subtree belongs to the origin server's retained tree. The proxying app
  never diffs the origin subtree — it forwards the origin's deltas verbatim
  (id-remapped). A **full-snapshot** (`META::RESYNC`) of the proxying app embeds
  the origin's current snapshot; the origin snapshot is requested with a
  `META::RESYNC` sent to the origin server (there is no proxy-specific opcode).
- **Renderer statelessness**: a renderer applies the remapped origin opcodes
  like any other opcodes; it holds no notion of "remote".

The full contract — id namespacing, the snapshot/`RESYNC` handshake, event
routing, SSR embedding, and the backpressure policy — is specified in
[PROXY.md](./PROXY.md).

---

## C. Semantic Control Nodes

Semantic controls encapsulate intent, two-way bindings, accessibility traits,
and local interaction physics. Rendering follows the [Dual-Mode Rendering
Pipeline](#2-dual-mode-rendering-pipeline--platform-delegation): **Native Token
Mode** when the node has no children; **Composite Override Mode** when it does.

### Button — `BUTTON` 0x20

An action trigger control.

| Property | ID | Type | Meaning |
|----------|----|------|---------|
| label text | `SET_TEXT` / `TEXT` | STRING | The button's text label (leaf mode fallback) |
| `ACTION_ID` | 0x2016 | U32 | Callback id that gates event delivery (Event Guards) |
| `BINDING_ID` | 0x2017 | U32 | Two-way binding id (bound to the action's value, if any) |
| `ENABLED` | 0x2003 | U8 | 1 = interactive, 0 = disabled |
| `STATE` | 0x2002 | F32 (enum) | Accessibility state (see OPCODE.md) |
| `EVENT_LISTENERS` | 0x2005 | U32 | Raw pointer listeners (down/move/up) for app-side tap composition |
| `COLOR`/`FONT_*`/`PADDING`/`BACKGROUND_COLOR`/… | — | — | Text & appearance modifiers (MODIFIERS.md) |

- **Native Token Mode (leaf):** no children → native button; the label is the
  node's text (`SET_TEXT`). If the text is also absent, render an empty
  platform button shell (leaf fallback). Button styles are renderer/token-owned.
- **Composite Override Mode (container):** children present → suppress default
  button chrome, render the custom label tree, wrap it with a native
  click/press gesture that reports `POINTER_DOWN`/`POINTER_UP` for the button's
  `ACTION_ID` callback.
- **Events:** the tap is the app-side composition of the raw pointer events
  (`POINTER_DOWN` then `POINTER_UP` on the same target). Without `ACTION_ID` /
  `BINDING_ID` / `EVENT_LISTENERS`, a renderer MUST drop the interaction (Event
  Guards).
- **Note (SwiftUI `Link`)**: SwiftUI's `Link` is `BUTTON` with an associated
  URL; the app handles the tap and opens the URL. No separate primitive.

### TextField / SecureField — `TEXT_FIELD` 0x21

Single-line text input; `SecureField` is the same component with `IS_SECURE`.

| Property | ID | Type | Meaning |
|----------|----|------|---------|
| `LABEL` | 0x200A | STRING | Caption label |
| `PROMPT` | 0x200B | STRING | Placeholder text |
| `IS_SECURE` | 0x200D | U8 | 1 = masked input (`SecureField`) |
| `BINDING_ID` | 0x2017 | U32 | Two-way binding id (text value) |
| `ENABLED`/`STATE` | 0x2003/0x2002 | — | Enabled / accessibility state |

- **Events** (see [EVENTS.md](./EVENTS.md)): `TEXT_CHANGED` (0x07) on every
  edit; `FOCUS_CHANGED` (0x08), `EDITING_CHANGED` (0x09), `SUBMIT` (0x0A) —
  draft. All gated by `BINDING_ID` or the matching `EVENT_LISTENERS` bits.
- **Security**: a secure field MUST mask characters and MUST NOT echo the value.

### TextEditor — `TEXT_EDITOR` 0x22

Multi-line text editing area.

- **Protocol**: a leaf node; content via `SET_TEXT`, value binding via
  `BINDING_ID` (0x2017).
- **Properties**: `LINE_LIMIT`, `TEXT_ALIGNMENT`, `TRUNCATION_MODE`,
  `IS_SECURE` (unused), text modifiers.
- **Events**: same as `TextField` — `TEXT_CHANGED` (0x07), `FOCUS_CHANGED`
  (0x08), `EDITING_CHANGED` (0x09), `SUBMIT` (0x0A) — gated by `BINDING_ID` /
  `EVENT_LISTENERS`.

### Toggle — `TOGGLE` 0x24

A boolean switch, checkbox, or button control. The **visual style is a token**,
not a separate component:

| Property | ID | Type | Meaning |
|----------|----|------|---------|
| `TOGGLE_STYLE` | 0x2018 | F32 (enum) | `Switch`=0 (default), `Checkbox`=1, `Button`=2 |
| `SELECTED` | 0x2004 | U8 | Checked state (0 off, 1 on) |
| `BINDING_ID` | 0x2017 | U32 | Two-way binding id (bool value) |
| `LABEL` | 0x200A | STRING | Optional caption |
| `ENABLED`/`STATE` | 0x2003/0x2002 | — | Enabled / accessibility state |

- **Native Token Mode (leaf):** renders the native control for the
  `TOGGLE_STYLE` token — a native switch, checkbox, or toggle button. The style
  token switches native variants **without emitting child nodes**.
- **Composite Override Mode (container):** a custom body (e.g. label + icon)
  wrapped with a native toggle gesture; `SELECTED` still drives the state.
- **Events:** a user change emits `VALUE_CHANGED` (0x06) with `B` = 0/1 — gated
  by `BINDING_ID`. The app writes it into `SELECTED`; the engine re-emits the
  `SELECTED` property.

### Slider — `SLIDER` 0x25

A continuous or stepped numeric range control.

| Property | ID | Type | Meaning |
|----------|----|------|---------|
| `VALUE` | 0x2006 | F32 | Current value |
| `MIN_VALUE` | 0x2007 | F32 | Inclusive minimum |
| `MAX_VALUE` | 0x2008 | F32 | Inclusive maximum |
| `STEP_VALUE` | 0x2009 | F32 | Stepped mode increment. When present, renderers set the native range's `step`; when absent the slider is continuous (`step="any"`). |
| `BINDING_ID` | 0x2017 | U32 | Two-way binding id (numeric value) |
| `ENABLED`/`STATE` | 0x2003/0x2002 | — | Enabled / accessibility state |

- **Native Token Mode (leaf):** native slider; the renderer owns 120 FPS
  client-side thumb dragging and resolves the semantic value from its own track
  geometry.
- **Composite Override Mode (container):** a custom track/thumb body wrapped
  with a native drag gesture that reports `VALUE_CHANGED`.
- **Events:** `VALUE_CHANGED` (0x06, `A=targetId, B=value (f32)`) — gated by
  `BINDING_ID`.

### Stepper — `STEPPER` 0x26

A discrete increment/decrement control. `VALUE` (0x2006), `STEP_VALUE`
(0x2009), `MIN_VALUE` (0x2007), `MAX_VALUE` (0x2008), `BINDING_ID` (0x2017).
Events: `VALUE_CHANGED` after each press.

### DatePicker — `DATE_PICKER` 0x27

A date & time selection modal/popover control.

- **Protocol**: a leaf node whose value is set with the **`PARAMETER::SET_DATE`**
  command (draft 0x04, see OPCODE.md): `A=nodeId, B=days since epoch (I32,
  pre-1970 negative), C=millis of day (U32, 0..86,400,000)`.
- **Properties**: `DATE_PICKER_MODE` (0x2013, enum: `Date`=0, `Time`=1,
  `DateAndTime`=2), `BINDING_ID` (0x2017), size modifiers.
- **Events**: `DATE_CHANGED` (draft 0x0D, `A=targetId, B=days (I32),
  C=millis of day (U32)`) — inline, gated by `BINDING_ID`.

### Picker — `PICKER` 0x28

A selection control rendered as a segment, dropdown menu, or wheel.

- **Protocol**: a container node whose **children are the options**, in display
  order (each a leaf whose text is the option label) — the same "options are
  children" rule as `Menu` action items.
- **Properties**: `SELECTION` (0x2010, U32 child index), `PICKER_STYLE`
  (0x2014, enum: `Menu`=0, `Segmented`=1, `Wheel`=2, `RadioGroup`=3),
  `BINDING_ID` (0x2017).
- **Events**: `VALUE_CHANGED` with `B` = the new selected child index — gated
  by `BINDING_ID`.

### Menu — `MENU` 0x29

A **semantic control**: contextual action trigger and popover container. The
client platform owns dynamic popover presentation, overlay placement, tap/focus
management, and accessibility focus trapping.

#### Dual-Mode Rendering Rules

- **Native Token Mode (Leaf Trigger):** with no custom trigger child node, the
  client MUST render its native system drop-down button shell using the
  designated trigger label property (the node's text via `SET_TEXT`, or
  `LABEL` 0x200A).
- **Composite Override Mode (Custom Trigger Container):** when a custom view
  tree (e.g. an `HStack` with an avatar image and text label) is designated as
  the menu trigger, the client MUST:
  1. suppress default OS drop-down button styling,
  2. render the custom trigger layout tree sent by the server,
  3. wrap that custom layout tree with native menu tap/click handlers, hover
     states, and popover anchor bindings.

#### Child Composition Rules

A `Menu` manages **two types of child view trees**:

1. **Trigger View** — the custom layout tree representing the clickable visual
   trigger element.
2. **Action Items** — child semantic nodes representing menu options (`Button`,
   `Toggle`, or nested sub-`Menu` nodes).

Renderers **MUST** map child `Button` and `Toggle` nodes inside a `Menu` directly
to **native OS menu item slots** rather than standard canvas/layout nodes.

- **Events**: `VALUE_CHANGED` with `B` = the chosen action item index — gated
  by `BINDING_ID` (0x2017).

### ColorPicker — `COLOR_PICKER` 0x2A

A native system color picker control.

- **Protocol**: a leaf node with `COLOR_VALUE` (0x2012, COLOR — packed
  `0xAARRGGBB`, sRGB) and `BINDING_ID` (0x2017).
- **Events**: `VALUE_CHANGED` — the value field carries the packed color **as an
  f32 bit pattern** of `0xAARRGGBB` (the app reinterprets it) — gated by
  `BINDING_ID`.

---

## Reserved component type IDs

| Range | Use |
|-------|-----|
| `0x01`–`0x08`, `0x0A`–`0x0B` | Primitive drawing & visual nodes (allocated, this file) |
| `0x09`, `0x0C`–`0x0F` | Future drawing nodes (unallocated; `0x09` formerly `AUDIO`) |
| `0x10`–`0x16`, `0x1B`–`0x1E` | Layout & container primitives (this file) |
| `0x17`–`0x1A` | Reserved (formerly composites) — never reused |
| `0x1F` | Future layout nodes (unallocated) |
| `0x20`–`0x22`, `0x24`–`0x2A` | Semantic control nodes (this file) |
| `0x23`, `0x2B`–`0x2F` | Future semantic controls (unallocated) |
| `0x30` | `MEDIA_CONTROLLER` (non-visual/resource, this file) |
| `0x31`–`0x7E` | Future categories (unallocated) |
| `0x7F` | `COMMENT` (utility) |
| `0x80`–`0xFF` | Reserved |
| `0x0100`–`0xFFFF` | Application/custom component types |

A renderer MUST handle an unknown component type by rendering a blank node and
continuing — it must not crash or stop decoding.

---

## Conformance

Each primitive's opcode footprint is covered by the golden vectors in
[CONFORMANCE.md](./CONFORMANCE.md). New primitives added here MUST add vectors
before implementation lands in any renderer.