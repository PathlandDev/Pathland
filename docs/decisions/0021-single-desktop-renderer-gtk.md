# ADR-0021: GTK as the single desktop renderer; Apple and Windows deferred

**Status:** Proposed
**Recorded:** 2026-12-02
**Scope:** Desktop renderer set, macOS/Windows platform support, build and CI
**Supersedes:** None (narrows the desktop renderer strategy)

## Context

Pathland currently ships two desktop renderers: GTK4 (`pathland-render-gtk`) and
Qt Quick (`pathland-render-qt`, a hybrid Rust + C++/moc crate). Both consume the
same opcode stream and are exercised by Rust and Kotlin/JVM demos.

The project’s primary desktop targets are Linux and macOS; Windows is
nice-to-have. Maintaining two desktop renderers is expensive: they duplicate
component mappings, layout, focus/input, lazy windows, media, theming, and CI
setup (GTK/GStreamer and Qt6 dev libraries). The Qt renderer also adds a C++
layer, `moc`, Qt LGPL deployment, and a second toolkit’s platform quirks.

An Apple-native renderer (UIKit/Mac Catalyst for iOS sharing, or
AppKit/SwiftUI for Mac-native) is the long-term macOS direction, but it is not
being built now. Windows has no native renderer.

## Decision

- **Remove the Qt Quick renderer and its demo.** Git history preserves the
  implementation; `pathland-render-core` (the toolkit-free decode/layout core)
  stays.
- **GTK is the single desktop renderer.** It is the first-class renderer on
  Linux and a **best-effort stopgap on macOS** until an Apple renderer exists.
- **The Apple-native renderer is deferred.** The C ABI/ring seam remains the
  integration path when it is built.
- **Windows is deferred/unsupported.** There is no native Windows desktop
  renderer in this decision.
- Update the architecture docs, build scripts, CI, and status files to match;
  keep Web/DOM, SSR, JVM, and the protocol unchanged.

## Rationale

- GTK is already implemented in Rust and covers the required Linux desktop:
  attributed text (Pango), media (GStreamer), navigation (`AdwNavigationView`),
  design tokens, and lazy windows. It does not add a C++ build or Qt LGPL
  deployment.
- Qt’s main advantage was consistent macOS/Windows coverage, but it is a
  framework-drawn scene graph, not native macOS/Windows controls, and the
  project now prefers a deferred Apple-native renderer over maintaining Qt.
- One desktop renderer halves the desktop maintenance surface and CI
  dependencies. The protocol is still proven by independent Web/SSR and desktop
  implementations.
- Keeping GTK on macOS as a stopgap avoids a complete desktop gap while the
  Apple renderer is deferred; its limitations are explicit.

## Alternatives

- **Keep Qt and drop GTK.** Rejected: Qt was judged a lost cause (C++/moc,
  LGPL deployment, and it still does not provide native macOS/Windows
  controls); GTK is simpler to keep in the Rust workspace.
- **Keep both until the Apple renderer lands.** Rejected: this preserves the
  maintenance and CI cost the project is trying to remove.
- **Build UIKit/AppKit now.** Deferred: the Apple renderer is a new Swift
  renderer and host integration project, not part of this decision.
- **Use a webview desktop shell instead.** Not selected: the Web/DOM renderer
  remains available, but a native-window desktop stopgap is wanted on macOS
  today.

## Consequences

- macOS runs GTK as a non-native stopgap: menus, IME, accessibility, text
  rendering, and app-bundle packaging are weaker than an AppKit/UIKit renderer.
  This is accepted temporarily.
- Windows has no native desktop renderer until one is planned.
- CI loses the Qt6 setup and headless Qt smoke; it gains a macOS GTK
  build/check path (full UI tests on macOS runners may be limited by the window
  server).
- The GTK renderer becomes the sole target for desktop parity work: focus and
  key reporting, `SCROLL_TO_ITEM` reveal, `ViewThatFits`, lazy final reports,
  and `SCROLL`/`WHEEL`.
- Removing Qt is a source-level removal only; the code remains recoverable from
  git history if the decision is revisited.

## Sources and current contract

- Renderer architecture: [AGENTS.md](../../AGENTS.md), [ADR-0002](0002-native-declarative-layout.md),
  [ADR-0007](0007-portable-protocol-core.md).
- Existing renderer inventories: `lib/rust/crates/pathland-render-gtk/status.md`,
  `lib/rust/crates/pathland-render-qt/status.md`.
- Desktop demo: `lib/java/pathland-desktop-demo/status.md`.
- Lazy reveal: [ADR-0020](0020-lazy-scroll-to-item-reveal.md).
