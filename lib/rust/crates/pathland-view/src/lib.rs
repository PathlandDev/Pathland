//! # pathland-view
//!
//! The Pathland SwiftUI-style view DSL. Core components (`VStack`, `HStack`,
//! `Text`) and decoupled modifiers build a retained **view tree**
//! (`pathland_engine::Node`) that the diff emitter in `pathland-core` turns into
//! declarative `TREE`/`PARAMETER` opcodes.
//!
//! ## The three operations
//!
//! Every concrete view exposes the same three operations, usable at creation or
//! chained, in **any order** (spec/DSL.md §2):
//!
//! - **values** — `Type::with(|c| …)` (static) / `view.with(|c| …)` (chained),
//!   where `c` is the view's fluent [`Configurable::Config`].
//! - **modifiers** — `Type::modifiers((A, B, …))` / `view.modifiers((A, B, …))`,
//!   where the modifiers are passed as a **tuple** (or a single modifier).
//! - **children** — `Type::children(vec![…])` / `view.children(vec![…])` on
//!   every content-bearing view (and the `vstack!`/`hstack!` macros).
//!
//! ```
//! use pathland_view::{vstack, text, View, ViewExt, Children, Padding, FontSize, Align};
//!
//! let node = VStack::with(|v| { v.spacing(8.0).alignment(Align::Center); })
//!     .children(vec![Box::new(text("a")), Box::new(text("b"))])
//!     .modifiers((Padding(16.0), FontSize(12.0)))
//!     .build();
//! # let _ = node;
//! # use pathland_view::VStack;
//! ```
//!
//! ## Decoupled modifiers
//!
//! Modifiers are **decoupled from views** (SwiftUI-style): any modifier applies
//! to any view through `modifiers(...)`, and application code composes
//! **custom modifiers** from the core ones by implementing `ViewModifier`:
//!
//! ```
//! use pathland_view::{View, ViewExt, ViewModifier, Node, Padding, Background, Color};
//!
//! struct Card;
//! impl ViewModifier for Card {
//!     fn apply(&self, node: &mut Node) {
//!         Padding(16.0).apply(node);
//!         Background(Color::argb(0xFF_EEEEEE)).apply(node);
//!     }
//! }
//!
//! // Works on any view:
//! let a = pathland_view::text("A").modifiers(Card);
//! let b = pathland_view::vstack![].modifiers(Card);
//! # let _ = (a, b);
//! ```
//!
//! Unsupported combinations are **allowed and ignored**: the modifier emits its
//! property and the renderer ignores what it cannot apply.
//!
//! ## No layout math
//!
//! The DSL describes structure + constraint properties only. It never computes
//! bounds; native renderers lay out their own elements.
//!
//! This crate is `no_std` + `alloc`.

#![no_std]
#![forbid(unsafe_op_in_unsafe_fn)]

#[cfg(test)]
extern crate std;

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

/// Re-exported for `vstack!`/`hstack!` macro hygiene (`$crate::Box`).
pub use alloc::boxed::Box;
/// Re-exported for `vstack!`/`hstack!` macro hygiene (`$crate::vec!`).
pub use alloc::vec;

use pathland_core::property_id;

pub use pathland_core;
pub use pathland_core::{AttributedString, LinkRun, StyleRun, TextAttribute};
pub use pathland_engine::{
    assign_ids, collect_input_handlers, collect_tap_handlers, component_type_id, AdaptiveTheme,
    Component, Engine, Gesture, InputHandlers, IntoSignalId, MediaController, MediaControllerRef,
    Node, Signal, SignalId, SignalValue, SignalValueKind, Theme, WritableSignal,
};

mod recognizer;

pub use recognizer::TapRecognizer;

pub mod state;

// ---------------------------------------------------------------------------
// Protocol traits
// ---------------------------------------------------------------------------

/// A composable view. Implement for custom views; the core components and
/// [`Modified`] wrappers implement it already.
pub trait View {
    /// Build the retained node for this view under the ambient [`Environment`].
    ///
    /// The environment carries subtree-scoped values (the style for a button,
    /// …). Java implements this scope with a thread-local; `no_std` Rust threads
    /// it explicitly through this method.
    fn build_env(&self, env: &mut Environment) -> Node;

    /// Build the retained node with a fresh, empty environment.
    fn build(&self) -> Node {
        self.build_env(&mut Environment::default())
    }

    /// A lazy-stack data source when this view is a `ForEach` (ADR-0014).
    /// Lazy stacks consume the source instead of rendering it as a child.
    fn lazy_source(&self) -> Option<&dyn LazySource> {
        None
    }
}

/// A windowed data source consumed by a `LazyVStack`/`LazyHStack` (ADR-0014).
///
/// The window is host-managed: `window()` returns the shared `(first, len)`
/// cell the host updates on `VISIBLE_RANGE` before rebuilding/emitting the
/// view tree.
pub trait LazySource {
    /// Total item count.
    fn count(&self) -> usize;
    /// The uniform main-axis item extent, if declared explicitly.
    fn extent(&self) -> Option<f32>;
    /// Per-item main-axis extents, if declared explicitly (variable-height stacks).
    fn extents(&self) -> Option<&[f32]> {
        None
    }
    /// The persistent key -> id-block map for keyed window reconcile.
    fn id_map(&self) -> Option<Rc<RefCell<BTreeMap<u64, (u32, u32)>>>> {
        None
    }
    /// Build one row view.
    fn build(&self, index: usize) -> Box<dyn View>;
    /// A stable key for the item at `index` (defaults to the index).
    fn key(&self, index: usize) -> u64 {
        index as u64
    }
    /// The shared window cell: `(first absolute index, item count)`.
    fn window(&self) -> Rc<Cell<(usize, usize)>>;
}

/// A view decorator (SwiftUI `ViewModifier`): transforms a node's properties.
///
/// Core modifiers (`Padding`, `FontSize`, `ForegroundStyle`, `Background`, …)
/// implement this; application code implements it to compose custom modifiers.
pub trait ViewModifier {
    /// Apply the modifier to `node` (mutating constraint properties).
    fn apply(&self, node: &mut Node);
}

/// A list of modifiers passed to [`ViewExt::modifiers`]. Implemented for a
/// single modifier and for tuples of modifiers (up to 12), so call sites read
/// `.modifiers(Padding(16.0))` or `.modifiers((Padding(16.0), FontSize(12.0)))`.
pub trait ModifierList {
    /// Box the modifiers into a uniform list (applied innermost-first).
    fn into_modifiers(self) -> Vec<Box<dyn ViewModifier>>;
}

impl<M: ViewModifier + 'static> ModifierList for M {
    fn into_modifiers(self) -> Vec<Box<dyn ViewModifier>> {
        vec![Box::new(self)]
    }
}

macro_rules! impl_modifier_list {
    ($($name:ident),+) => {
        impl<$($name: ViewModifier + 'static),+> ModifierList for ($($name,)+) {
            #[allow(non_snake_case, clippy::vec_init_then_push)]
            fn into_modifiers(self) -> Vec<Box<dyn ViewModifier>> {
                let ($($name,)+) = self;
                let mut list: Vec<Box<dyn ViewModifier>> = Vec::new();
                $( list.push(Box::new($name)); )+
                list
            }
        }
    };
}

impl_modifier_list!(M0);
impl_modifier_list!(M0, M1);
impl_modifier_list!(M0, M1, M2);
impl_modifier_list!(M0, M1, M2, M3);
impl_modifier_list!(M0, M1, M2, M3, M4);
impl_modifier_list!(M0, M1, M2, M3, M4, M5);
impl_modifier_list!(M0, M1, M2, M3, M4, M5, M6);
impl_modifier_list!(M0, M1, M2, M3, M4, M5, M6, M7);
impl_modifier_list!(M0, M1, M2, M3, M4, M5, M6, M7, M8);
impl_modifier_list!(M0, M1, M2, M3, M4, M5, M6, M7, M8, M9);
impl_modifier_list!(M0, M1, M2, M3, M4, M5, M6, M7, M8, M9, M10);
impl_modifier_list!(M0, M1, M2, M3, M4, M5, M6, M7, M8, M9, M10, M11);

/// A view whose **values** (structural/layout properties, a control's bound
/// value) are configured through a fluent [`Config`](Configurable::Config).
///
/// `view.with(|c| …)` applies the configurator to an existing view; the static
/// entry `Type::with(|c| …)` (generated per component) creates one.
pub trait Configurable: View + Sized {
    /// This view's config type.
    type Config: Default;
    /// The current config.
    fn config(&self) -> &Self::Config;
    /// The mutable config (the `with` closure receives this).
    fn config_mut(&mut self) -> &mut Self::Config;

    /// Configure this view's values (`with(...)`).
    ///
    /// The closure receives the mutable config; fluent setters return
    /// `&mut Config` and are discarded, so the common form is
    /// `.with(|c| { c.spacing(8.0); })`.
    fn with(mut self, configure: impl FnOnce(&mut Self::Config)) -> Self {
        configure(self.config_mut());
        self
    }
}

/// A **content-bearing** view: a container (stack/grid/scroll) or a control
/// whose content is supplied as children.
pub trait Children: View + Sized {
    /// Replace this view's children.
    fn set_children(&mut self, children: Vec<Box<dyn View>>);

    /// Supply this view's content ({@code children(...)}).
    fn children(mut self, children: Vec<Box<dyn View>>) -> Self {
        self.set_children(children);
        self
    }
}

/// Blanket authoring extensions on any [`View`].
pub trait ViewExt: View + Sized {
    /// Apply one or more modifiers (innermost-first). The list is a single
    /// modifier or a tuple: `.modifiers(Padding(16.0))`,
    /// `.modifiers((Padding(16.0), FontSize(12.0)))`.
    fn modifiers<L: ModifierList>(self, modifiers: L) -> Modified<Self> {
        Modified {
            view: self,
            mods: modifiers.into_modifiers(),
        }
    }

    /// Scope a [`ButtonStyle`] down this subtree (the active style for any
    /// `Button` whose own content it supplies).
    fn button_style(self, style: impl ButtonStyle + 'static) -> WithButtonStyle<Self> {
        WithButtonStyle {
            view: self,
            style: Rc::new(style),
        }
    }

    /// Scope a [`VideoStyle`] down this subtree (the active style for any
    /// `Video` surface whose control content it supplies).
    fn video_style(self, style: impl VideoStyle + 'static) -> WithVideoStyle<Self> {
        WithVideoStyle {
            view: self,
            style: Rc::new(style),
        }
    }

    /// Scope a [`ListStyle`] down this subtree (the active style for any
    /// `List` whose rows it decorates).
    fn list_style(self, style: impl ListStyle + 'static) -> WithListStyle<Self> {
        WithListStyle {
            view: self,
            style: Rc::new(style),
        }
    }
}

impl<T: View> ViewExt for T {}

// ---------------------------------------------------------------------------
// Environment + styles
// ---------------------------------------------------------------------------

/// The subtree-scoped environment — the one inheritance mechanism.
///
/// Java implements this scope with a thread-local over the synchronous render
/// pass; `no_std` Rust threads it explicitly through [`View::build_env`]. A
/// style-setting wrapper saves/restores the slot around building its subtree.
#[derive(Default)]
pub struct Environment {
    button_style: Option<Rc<dyn ButtonStyle>>,
    video_style: Option<Rc<dyn VideoStyle>>,
    list_style: Option<Rc<dyn ListStyle>>,
}

impl Environment {
    /// An empty environment.
    pub fn new() -> Self {
        Self::default()
    }

    /// The active button style (defaults to [`PlainButtonStyle`]).
    pub fn button_style(&self) -> Rc<dyn ButtonStyle> {
        self.button_style
            .clone()
            .unwrap_or_else(|| Rc::new(PlainButtonStyle))
    }

    /// The active video style (defaults to [`NativeVideoStyle`]).
    pub fn video_style(&self) -> Rc<dyn VideoStyle> {
        self.video_style
            .clone()
            .unwrap_or_else(|| Rc::new(NativeVideoStyle))
    }

    /// The active list style (defaults to [`PlainListStyle`]).
    pub fn list_style(&self) -> Rc<dyn ListStyle> {
        self.list_style
            .clone()
            .unwrap_or_else(|| Rc::new(PlainListStyle))
    }
}

/// A button style: supplies a button's **content** (the control owns the native
/// component and the interaction). `None` = the control's native content.
pub trait ButtonStyle {
    /// Build the styled content for `config`, or `None` for the native path.
    fn make_body(&self, config: &ButtonConfig) -> Option<Box<dyn View>>;
}

/// The default style: the button's own label (native path, no content view).
pub struct PlainButtonStyle;

impl ButtonStyle for PlainButtonStyle {
    fn make_body(&self, _config: &ButtonConfig) -> Option<Box<dyn View>> {
        None
    }
}

/// A bordered button style: the label with padding + a border.
pub struct BorderedButtonStyle;

impl ButtonStyle for BorderedButtonStyle {
    fn make_body(&self, config: &ButtonConfig) -> Option<Box<dyn View>> {
        let label = Text::with(|t| {
            t.text(config.label.clone());
        })
        .modifiers((
            Padding(8.0),
            Border::new(Color::argb(0xFF_888888), 1.0),
        ));
        Some(Box::new(label))
    }
}

/// A video style: supplies a [`Video`] surface's **content** — the transport
/// control UI shown over/next to the playback (spec DSL.md §5.7). The control
/// owns the native component and the media binding; a style only supplies
/// content and never installs a binding. `None` = the renderer's native controls.
pub trait VideoStyle {
    /// Build the styled content for `config`, or `None` for the native path.
    fn make_body(&self, config: &VideoStyleConfig) -> Option<Box<dyn View>>;
}

/// What a [`VideoStyle`] reads (spec DSL.md §5.7): the surface's controller, so
/// the style's own controls can drive the same playback.
pub struct VideoStyleConfig {
    controller: Option<Rc<MediaController>>,
}

impl VideoStyleConfig {
    /// The controller this surface renders (`None` for an unbound surface).
    pub fn controller(&self) -> Option<&Rc<MediaController>> {
        self.controller.as_ref()
    }
}

/// The default style: renderer-native controls (no content view, so the surface
/// stays a leaf in Native Token Mode).
pub struct NativeVideoStyle;

impl VideoStyle for NativeVideoStyle {
    fn make_body(&self, _config: &VideoStyleConfig) -> Option<Box<dyn View>> {
        None
    }
}

/// A view wrapped by a scoped [`VideoStyle`] (applied via
/// [`ViewExt::video_style`]).
pub struct WithVideoStyle<V> {
    view: V,
    style: Rc<dyn VideoStyle>,
}

impl<V: View> View for WithVideoStyle<V> {
    fn build_env(&self, env: &mut Environment) -> Node {
        let previous = env.video_style.take();
        env.video_style = Some(self.style.clone());
        let node = self.view.build_env(env);
        env.video_style = previous;
        node
    }
}

impl<V: Configurable> Configurable for WithVideoStyle<V> {
    type Config = V::Config;
    fn config(&self) -> &Self::Config {
        self.view.config()
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        self.view.config_mut()
    }
}

// ---------------------------------------------------------------------------
// List style
// ---------------------------------------------------------------------------

const LIST_ROW_PADDING_VERTICAL: f32 = 10.0;
const LIST_ROW_PADDING_HORIZONTAL: f32 = 16.0;
const LIST_SEPARATOR_WIDTH: f32 = 1.0;
const LIST_SEPARATOR_INSET: f32 = 16.0;
const LIST_SIDEBAR_PADDING_VERTICAL: f32 = 8.0;
const LIST_SIDEBAR_PADDING_HORIZONTAL: f32 = 8.0;
const LIST_SIDEBAR_ROW_GAP_OUTER: f32 = 2.0;
const LIST_ROW_OVERHEAD: f32 = LIST_ROW_PADDING_VERTICAL * 2.0 + LIST_SEPARATOR_WIDTH;
const LIST_SIDEBAR_ROW_OVERHEAD: f32 =
    LIST_SIDEBAR_PADDING_VERTICAL * 2.0 + LIST_SIDEBAR_ROW_GAP_OUTER * 2.0;

/// Per-row data handed to a [`ListStyle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListRowConfig {
    /// Absolute row index.
    pub index: usize,
    /// Total row count.
    pub item_count: usize,
    /// Whether the row is selected. The Rust DSL has no selection state yet;
    /// the field keeps the style contract aligned with the JVM DSL.
    pub selected: bool,
}

// @ref spec/DSL.md#57-styleable-controls-the-style-contract [implements] — ListStyle
/// A list style: decorates the row container and each row of a [`List`].
///
/// `make_body` receives the built row container; `make_row` decorates one row
/// before it enters the list. Styles never change the list's data source or
/// windowing (spec/DSL.md §ListStyle).
pub trait ListStyle {
    /// Wrap the list's row container (scroll content chrome).
    fn make_body(&self, rows: Node, item_count: usize) -> Node {
        let _ = item_count;
        rows
    }

    /// Decorate a single row before it enters the list.
    fn make_row(&self, content: Node, config: &ListRowConfig) -> Node {
        let _ = config;
        content
    }

    /// Extra main-axis extent each row gains from this style's chrome.
    fn row_extent_overhead(&self) -> f32 {
        0.0
    }

    /// The scroll viewport background; `None` uses `list.background`.
    fn viewport_background(&self) -> Option<Color> {
        None
    }
}

fn list_token(node: &mut Node, property: u16, path: &str) {
    node.token_properties.insert(property, String::from(path));
}

fn list_row_padding(node: &mut Node, vertical: f32, horizontal: f32) {
    node.properties
        .insert(property_id::PADDING_TOP, vertical.to_bits());
    node.properties
        .insert(property_id::PADDING_RIGHT, horizontal.to_bits());
    node.properties
        .insert(property_id::PADDING_BOTTOM, vertical.to_bits());
    node.properties
        .insert(property_id::PADDING_LEFT, horizontal.to_bits());
}

fn list_divider() -> Node {
    let mut divider = plain_node(Component::Divider, Vec::new(), BTreeMap::new());
    list_token(&mut divider, property_id::COLOR, "list.separator");
    divider
}

fn list_separator(inset: bool) -> Node {
    let divider = list_divider();
    if !inset {
        return divider;
    }
    let mut row = plain_node(Component::VStack, vec![divider], BTreeMap::new());
    row.properties
        .insert(property_id::PADDING_LEFT, LIST_SEPARATOR_INSET.to_bits());
    row
}

fn list_row(
    content: Node,
    config: &ListRowConfig,
    selected_background: &str,
    padding_vertical: f32,
    padding_horizontal: f32,
    separator_inset: bool,
    separators: bool,
) -> Node {
    let mut row = content;
    list_row_padding(&mut row, padding_vertical, padding_horizontal);
    row.properties
        .insert(property_id::WIDTH, pathland_core::size::FILL.to_bits());
    row.property_bindings.remove(&property_id::WIDTH);
    if config.selected {
        list_token(&mut row, property_id::BACKGROUND_COLOR, selected_background);
    }
    row.properties
        .insert(property_id::SELECTED, u32::from(config.selected));
    row.property_bindings.remove(&property_id::SELECTED);

    let row = if !separators || config.index + 1 >= config.item_count {
        row
    } else {
        plain_node(
            Component::VStack,
            vec![row, list_separator(separator_inset)],
            BTreeMap::new(),
        )
    };
    let mut row = row;
    row.properties.insert(
        property_id::ROLE,
        (pathland_core::role::LIST_ITEM as f32).to_bits(),
    );
    row
}

/// The default list style: rows with separators and no grouped surface.
pub struct PlainListStyle;

impl ListStyle for PlainListStyle {
    fn row_extent_overhead(&self) -> f32 {
        LIST_ROW_OVERHEAD
    }

    fn make_row(&self, content: Node, config: &ListRowConfig) -> Node {
        list_row(
            content,
            config,
            "list.row.selected.background",
            LIST_ROW_PADDING_VERTICAL,
            LIST_ROW_PADDING_HORIZONTAL,
            false,
            true,
        )
    }
}

/// A grouped list: the full-width surface behind the rows.
pub struct GroupedListStyle;

impl ListStyle for GroupedListStyle {
    fn row_extent_overhead(&self) -> f32 {
        LIST_ROW_OVERHEAD
    }

    fn make_row(&self, content: Node, config: &ListRowConfig) -> Node {
        list_row(
            content,
            config,
            "list.row.selected.background",
            LIST_ROW_PADDING_VERTICAL,
            LIST_ROW_PADDING_HORIZONTAL,
            true,
            true,
        )
    }

    fn make_body(&self, rows: Node, _item_count: usize) -> Node {
        let mut rows = rows;
        list_token(&mut rows, property_id::BACKGROUND_COLOR, "list.group.background");
        rows
    }
}

/// An inset grouped list: a rounded surface inset from the viewport edges.
pub struct InsetGroupedListStyle;

impl ListStyle for InsetGroupedListStyle {
    fn row_extent_overhead(&self) -> f32 {
        LIST_ROW_OVERHEAD
    }

    fn make_row(&self, content: Node, config: &ListRowConfig) -> Node {
        list_row(
            content,
            config,
            "list.row.selected.background",
            LIST_ROW_PADDING_VERTICAL,
            LIST_ROW_PADDING_HORIZONTAL,
            true,
            true,
        )
    }

    fn make_body(&self, rows: Node, _item_count: usize) -> Node {
        let mut card = rows;
        list_token(
            &mut card,
            property_id::BACKGROUND_COLOR,
            "list.group.background",
        );
        card.properties.insert(property_id::CLIPS_TO_BOUNDS, 1);
        CornerRadius(Length::token("list.group.radius")).apply(&mut card);
        let mut outer = plain_node(Component::VStack, vec![card], BTreeMap::new());
        Padding(Length::token("list.group.inset")).apply(&mut outer);
        outer
    }
}

/// An inset list: full-width rows with inset separators and no grouped card.
pub struct InsetListStyle;

impl ListStyle for InsetListStyle {
    fn row_extent_overhead(&self) -> f32 {
        LIST_ROW_OVERHEAD
    }

    fn make_row(&self, content: Node, config: &ListRowConfig) -> Node {
        list_row(
            content,
            config,
            "list.row.selected.background",
            LIST_ROW_PADDING_VERTICAL,
            LIST_ROW_PADDING_HORIZONTAL,
            true,
            true,
        )
    }
}

/// A sidebar list: compact rows, no separators, accent selection.
pub struct SidebarListStyle;

impl ListStyle for SidebarListStyle {
    fn row_extent_overhead(&self) -> f32 {
        LIST_SIDEBAR_ROW_OVERHEAD
    }

    fn make_row(&self, content: Node, config: &ListRowConfig) -> Node {
        let mut row = list_row(
            content,
            config,
            "list.sidebar.selected.background",
            LIST_SIDEBAR_PADDING_VERTICAL,
            LIST_SIDEBAR_PADDING_HORIZONTAL,
            false,
            false,
        );
        row.properties.remove(&property_id::ROLE);
        row.properties.remove(&property_id::SELECTED);
        CornerRadius(Length::token("control.radius")).apply(&mut row);

        let mut outer = plain_node(Component::VStack, vec![row], BTreeMap::new());
        outer
            .properties
            .insert(property_id::PADDING_TOP, LIST_SIDEBAR_ROW_GAP_OUTER.to_bits());
        outer.properties.insert(
            property_id::PADDING_BOTTOM,
            LIST_SIDEBAR_ROW_GAP_OUTER.to_bits(),
        );
        outer
            .properties
            .insert(property_id::WIDTH, pathland_core::size::FILL.to_bits());
        outer.properties.insert(
            property_id::SELECTED,
            u32::from(config.selected),
        );
        outer.properties.insert(
            property_id::ROLE,
            (pathland_core::role::LIST_ITEM as f32).to_bits(),
        );
        outer
    }

    fn make_body(&self, rows: Node, _item_count: usize) -> Node {
        let mut rows = rows;
        list_token(
            &mut rows,
            property_id::BACKGROUND_COLOR,
            "list.sidebar.background",
        );
        ForegroundStyle(Color::token("list.sidebar.foreground")).apply(&mut rows);
        rows
    }

    fn viewport_background(&self) -> Option<Color> {
        Some(Color::token("list.sidebar.background"))
    }
}

/// A view wrapped by a scoped [`ListStyle`] (applied via
/// [`ViewExt::list_style`]).
pub struct WithListStyle<V> {
    view: V,
    style: Rc<dyn ListStyle>,
}

impl<V: View> View for WithListStyle<V> {
    fn build_env(&self, env: &mut Environment) -> Node {
        let previous = env.list_style.take();
        env.list_style = Some(self.style.clone());
        let node = self.view.build_env(env);
        env.list_style = previous;
        node
    }
}

impl<V: Configurable> Configurable for WithListStyle<V> {
    type Config = V::Config;
    fn config(&self) -> &Self::Config {
        self.view.config()
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        self.view.config_mut()
    }
}

/// A view wrapped by a scoped [`ButtonStyle`] (applied via
/// [`ViewExt::button_style`]).
pub struct WithButtonStyle<V> {
    view: V,
    style: Rc<dyn ButtonStyle>,
}

impl<V: View> View for WithButtonStyle<V> {
    fn build_env(&self, env: &mut Environment) -> Node {
        let previous = env.button_style.take();
        env.button_style = Some(self.style.clone());
        let node = self.view.build_env(env);
        env.button_style = previous;
        node
    }
}

impl<V: Configurable> Configurable for WithButtonStyle<V> {
    type Config = V::Config;
    fn config(&self) -> &Self::Config {
        self.view.config()
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        self.view.config_mut()
    }
}

/// A view wrapped by a list of modifiers (applied innermost-first at `build`).
pub struct Modified<V> {
    view: V,
    mods: Vec<Box<dyn ViewModifier>>,
}

impl<V: View> View for Modified<V> {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = self.view.build_env(_env);
        for modifier in &self.mods {
            modifier.apply(&mut node);
        }
        node
    }
}

impl<V: core::fmt::Debug> core::fmt::Debug for Modified<V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Modified")
            .field("view", &self.view)
            .field("mods", &self.mods.len())
            .finish()
    }
}

impl<V: Configurable> Configurable for Modified<V> {
    type Config = V::Config;
    fn config(&self) -> &Self::Config {
        self.view.config()
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        self.view.config_mut()
    }
}

impl<V: Children> Children for Modified<V> {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.view.set_children(children);
    }
}

/// Generate the static `with` / `modifiers` entries for a component. Requires
/// `Default + Configurable`.
macro_rules! view_statics {
    ($t:ty) => {
        impl $t {
            /// Create a default view and configure its values.
            pub fn with(configure: impl FnOnce(&mut <$t as Configurable>::Config)) -> Self {
                let mut view = <$t>::default();
                configure(view.config_mut());
                view
            }

            /// Create a default view, then apply modifiers.
            pub fn modifiers<L: ModifierList>(modifiers: L) -> Modified<Self> {
                ViewExt::modifiers(<$t>::default(), modifiers)
            }
        }
    };
}

/// Generate the static `children` entry for a content-bearing component.
/// Requires `Default + Children`.
macro_rules! children_static {
    ($t:ty) => {
        impl $t {
            /// Create a default view, then supply its children.
            pub fn children(children: Vec<Box<dyn View>>) -> Self {
                let mut view = <$t>::default();
                view.set_children(children);
                view
            }
        }
    };
}

/// A `Debug` impl for a container that prints its child count (children are
/// `Box<dyn View>` and are not `Debug`/`Clone`).
macro_rules! container_debug {
    ($t:ty) => {
        impl core::fmt::Debug for $t {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.debug_struct(stringify!($t))
                    .field("children", &self.children.len())
                    .finish()
            }
        }
    };
}

// ---------------------------------------------------------------------------
// Shared enums
// ---------------------------------------------------------------------------

/// Cross-axis alignment values for stacks and the `Frame` compound modifier.
///
/// These are emitted as the `ALIGNMENT` (0x0002) property with an `ENUM` value
/// type (low byte of the property value). Alignment is **position-only**
/// (codes 0–2; the protocol's 2D codes 3–8 are the other positions, see
/// spec/PRIMITIVES.md §ZStack): stretching is a child's `FILL` size, never an
/// alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    /// Align to the leading (start) edge.
    #[default]
    Leading,
    /// Center along the cross axis.
    Center,
    /// Align to the trailing (end) edge.
    Trailing,
}

impl Align {
    /// The protocol enum value for this alignment.
    pub fn value(self) -> u8 {
        match self {
            Align::Leading => 0,
            Align::Center => 1,
            Align::Trailing => 2,
        }
    }
}

/// Shape geometry for a `SHAPE` node (the `SHAPE_KIND` enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShapeKind {
    Circle = 0,
    #[default]
    Rectangle = 1,
    RoundedRectangle = 2,
    Capsule = 3,
    Ellipse = 4,
    Path = 5,
}

impl ShapeKind {
    /// The protocol enum value for this shape.
    pub fn value(self) -> u8 {
        self as u8
    }
}

/// A `SCROLLVIEW`'s scroll axis (the `SCROLL_AXIS` enum, spec/PRIMITIVES.md
/// §ScrollView). The view is layout-greedy on this axis; the cross axis hugs its
/// content (a `Fill`-sized content child propagates `Fill`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollAxis {
    /// Scroll vertically (the default).
    #[default]
    Vertical,
    /// Scroll horizontally.
    Horizontal,
}

impl ScrollAxis {
    /// The protocol enum value for this axis.
    pub fn value(self) -> u8 {
        match self {
            ScrollAxis::Vertical => 0,
            ScrollAxis::Horizontal => 1,
        }
    }
}

// ---------------------------------------------------------------------------
// Modifiers
// ---------------------------------------------------------------------------

/// A config value that is either a **static** value or a **signal binding**
/// (spec DSL.md §2): a static value emits as a plain property; a signal becomes a
/// node-level binding that re-emits only that property when it changes. This is
/// the Rust realization of "every value member accepts a raw value or a signal".
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reactive<T> {
    /// A raw, non-reactive value.
    Static(T),
    /// A property bound to a signal.
    Signal(SignalId),
}

/// Convert a raw value or a signal into a [`Reactive`] config value. Implemented
/// for `T` (static) and for `Signal<T>`/`WritableSignal<T>` (binding); the former
/// `Bound` modifier folds into this.
pub trait IntoReactive<T> {
    /// Convert into a [`Reactive`].
    fn into_reactive(self) -> Reactive<T>;
}

impl<T> IntoReactive<T> for T {
    fn into_reactive(self) -> Reactive<T> {
        Reactive::Static(self)
    }
}

impl<T> IntoReactive<T> for Signal<T> {
    fn into_reactive(self) -> Reactive<T> {
        Reactive::Signal(self.id())
    }
}

impl<T> IntoReactive<T> for WritableSignal<T> {
    fn into_reactive(self) -> Reactive<T> {
        Reactive::Signal(self.id())
    }
}

/// Apply a reactive f32 property (static value or signal binding).
fn reactive_f32(node: &mut Node, prop: u16, r: &Reactive<f32>) {
    match r {
        Reactive::Static(v) => {
            node.properties.insert(prop, v.to_bits());
        }
        Reactive::Signal(id) => {
            node.property_bindings.insert(prop, *id);
        }
    }
}

/// A length value: a literal dp/point value or a **design-token reference**
/// (spec/TOKENS.md). A token reference emits the `DESIGN_TOKEN` value type in an
/// F32-typed property and is resolved by the renderer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    /// A literal value in device pixels/points.
    Literal(f32),
    /// A design-token path (e.g. `space.2`, `font.body.size`).
    Token(&'static str),
}

impl Length {
    /// A design-token reference.
    pub const fn token(path: &'static str) -> Self {
        Length::Token(path)
    }

    /// A literal length.
    pub const fn of(value: f32) -> Self {
        Length::Literal(value)
    }
}

/// A static, signal-bound, or token length used by a modifier config.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LengthValue {
    /// A static value or signal binding.
    Reactive(Reactive<f32>),
    /// A design-token reference.
    Token(&'static str),
}

/// Convert a raw/signal length or a [`Length`] token into a [`LengthValue`].
pub trait IntoLength {
    /// Convert into a [`LengthValue`].
    fn into_length(self) -> LengthValue;
}

impl IntoLength for f32 {
    fn into_length(self) -> LengthValue {
        LengthValue::Reactive(Reactive::Static(self))
    }
}

impl IntoLength for Reactive<f32> {
    fn into_length(self) -> LengthValue {
        LengthValue::Reactive(self)
    }
}

impl IntoLength for Signal<f32> {
    fn into_length(self) -> LengthValue {
        LengthValue::Reactive(Reactive::Signal(self.id()))
    }
}

impl IntoLength for WritableSignal<f32> {
    fn into_length(self) -> LengthValue {
        LengthValue::Reactive(Reactive::Signal(self.id()))
    }
}

impl IntoLength for Length {
    fn into_length(self) -> LengthValue {
        match self {
            Length::Literal(v) => LengthValue::Reactive(Reactive::Static(v)),
            Length::Token(path) => LengthValue::Token(path),
        }
    }
}

/// Apply a length property: a literal/signal behaves like [`reactive_f32`]; a
/// token reference rides `Node::token_properties` as `DESIGN_TOKEN`.
fn apply_length(node: &mut Node, prop: u16, value: &LengthValue) {
    match value {
        LengthValue::Reactive(r) => reactive_f32(node, prop, r),
        LengthValue::Token(path) => {
            node.properties.remove(&prop);
            node.token_properties.insert(prop, String::from(*path));
        }
    }
}

/// Apply a reactive enum property (a `u8` code stored as `F32`).
fn reactive_enum(node: &mut Node, prop: u16, r: &Reactive<u8>) {
    match r {
        Reactive::Static(v) => {
            node.properties.insert(prop, (*v as f32).to_bits());
        }
        Reactive::Signal(id) => {
            node.property_bindings.insert(prop, *id);
        }
    }
}

/// Apply a reactive u32 property.
fn reactive_u32(node: &mut Node, prop: u16, r: &Reactive<u32>) {
    match r {
        Reactive::Static(v) => {
            node.properties.insert(prop, *v);
        }
        Reactive::Signal(id) => {
            node.property_bindings.insert(prop, *id);
        }
    }
}

/// Apply a reactive color property (literal/token static, or signal binding).
fn reactive_color(node: &mut Node, prop: u16, r: &Reactive<Color>) {
    match r {
        Reactive::Static(c) => apply_color(node, prop, *c),
        Reactive::Signal(id) => {
            node.property_bindings.insert(prop, *id);
        }
    }
}

/// Uniform padding (a styling modifier, applied to any view). `Padding(16.0)` is
/// static; `Padding(signal)` binds `PADDING` to a signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Padding {
    value: LengthValue,
}

/// A uniform padding value (raw, signal, or token).
#[allow(non_snake_case)]
pub fn Padding(value: impl IntoLength) -> Padding {
    Padding {
        value: value.into_length(),
    }
}

/// Text font size in points. `FontSize(28.0)` static, `FontSize(signal)` bound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontSize {
    value: LengthValue,
}

/// A font size value (raw, signal, or token).
#[allow(non_snake_case)]
pub fn FontSize(value: impl IntoLength) -> FontSize {
    FontSize {
        value: value.into_length(),
    }
}

/// Predefined typography from the design system (SwiftUI `Font.TextStyle`),
/// carried by the `TEXT_STYLE` property. The renderer owns the concrete
/// size/weight (spec/MODIFIERS.md §2). A heading style (`LargeTitle`…
/// `Headline`) implies a heading element; the rest render as plain text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TextStyle {
    LargeTitle = 0,
    Title = 1,
    Title2 = 2,
    Title3 = 3,
    Headline = 4,
    Subheadline = 5,
    Body = 6,
    Callout = 7,
    Footnote = 8,
    Caption = 9,
    Caption2 = 10,
}

impl TextStyle {
    /// The protocol enum code.
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// A font design axis (SwiftUI `Font.Design`), carried by `FONT_DESIGN`. The
/// value is itself a [`ViewModifier`] (`.modifiers(FontDesign::Serif)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FontDesign {
    Default = 0,
    Serif = 1,
    Rounded = 2,
    Monospaced = 3,
}

impl FontDesign {
    /// The protocol enum code.
    pub const fn code(self) -> u8 {
        self as u8
    }
}

impl ViewModifier for FontDesign {
    fn apply(&self, node: &mut Node) {
        node.properties
            .insert(property_id::FONT_DESIGN, (self.code() as f32).to_bits());
    }
}

/// A font specification (SwiftUI `Font`): a predefined typography, a custom
/// family + size, or a system size/weight/design. The value is itself a
/// [`ViewModifier`] (`.modifiers(Font::headline())`); raw modifiers
/// (`FontSize`, `FontWeight`, `FontFamily`, `FontDesign`) layer on top.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Font {
    style: Option<TextStyle>,
    family: Option<&'static str>,
    size: Option<f32>,
    weight: Option<f32>,
    design: Option<FontDesign>,
}

impl Font {
    const fn styled(style: TextStyle) -> Self {
        Self {
            style: Some(style),
            family: None,
            size: None,
            weight: None,
            design: None,
        }
    }

    pub const fn large_title() -> Self {
        Self::styled(TextStyle::LargeTitle)
    }
    pub const fn title() -> Self {
        Self::styled(TextStyle::Title)
    }
    pub const fn title2() -> Self {
        Self::styled(TextStyle::Title2)
    }
    pub const fn title3() -> Self {
        Self::styled(TextStyle::Title3)
    }
    pub const fn headline() -> Self {
        Self::styled(TextStyle::Headline)
    }
    pub const fn subheadline() -> Self {
        Self::styled(TextStyle::Subheadline)
    }
    pub const fn body() -> Self {
        Self::styled(TextStyle::Body)
    }
    pub const fn callout() -> Self {
        Self::styled(TextStyle::Callout)
    }
    pub const fn footnote() -> Self {
        Self::styled(TextStyle::Footnote)
    }
    pub const fn caption() -> Self {
        Self::styled(TextStyle::Caption)
    }
    pub const fn caption2() -> Self {
        Self::styled(TextStyle::Caption2)
    }

    /// A custom font family + size (SwiftUI `.font(.custom(name:size:))`).
    pub const fn custom(family: &'static str, size: f32) -> Self {
        Self {
            style: None,
            family: Some(family),
            size: Some(size),
            weight: None,
            design: None,
        }
    }

    /// A system font with an exact size.
    pub const fn system(size: f32) -> Self {
        Self {
            style: None,
            family: None,
            size: Some(size),
            weight: None,
            design: None,
        }
    }

    /// A system font with an exact size + weight.
    pub const fn system_weight(size: f32, weight: f32) -> Self {
        Self {
            style: None,
            family: None,
            size: Some(size),
            weight: Some(weight),
            design: None,
        }
    }

    /// A fully-custom typography: family + size + weight + design.
    pub const fn custom_full(
        family: &'static str,
        size: f32,
        weight: f32,
        design: FontDesign,
    ) -> Self {
        Self {
            style: None,
            family: Some(family),
            size: Some(size),
            weight: Some(weight),
            design: Some(design),
        }
    }
}

impl ViewModifier for Font {
    fn apply(&self, node: &mut Node) {
        if let Some(style) = self.style {
            node.properties
                .insert(property_id::TEXT_STYLE, (style.code() as f32).to_bits());
        }
        if let Some(family) = self.family {
            node.string_properties
                .insert(property_id::FONT_FAMILY, String::from(family));
        }
        if let Some(size) = self.size {
            node.properties
                .insert(property_id::FONT_SIZE, size.to_bits());
        }
        if let Some(weight) = self.weight {
            node.properties
                .insert(property_id::FONT_WEIGHT, weight.to_bits());
        }
        if let Some(design) = self.design {
            node.properties
                .insert(property_id::FONT_DESIGN, (design.code() as f32).to_bits());
        }
    }
}

/// A custom font family (`FONT_FAMILY`, a `STRING` property).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontFamily(pub &'static str);

impl FontFamily {
    /// Reference a font-family design token (e.g. `font.body.family`).
    pub const fn token(path: &'static str) -> FontFamilyToken {
        FontFamilyToken(path)
    }
}

impl ViewModifier for FontFamily {
    fn apply(&self, node: &mut Node) {
        node.string_properties
            .insert(property_id::FONT_FAMILY, String::from(self.0));
    }
}

/// A **font-family design-token reference** (`FONT_FAMILY` with the
/// `DESIGN_TOKEN` value type); created with [`FontFamily::token`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontFamilyToken(pub &'static str);

impl ViewModifier for FontFamilyToken {
    fn apply(&self, node: &mut Node) {
        node.string_properties.remove(&property_id::FONT_FAMILY);
        node.token_properties
            .insert(property_id::FONT_FAMILY, String::from(self.0));
    }
}

/// An sRGB color or a **design-token reference**, with dual identity mirroring
/// SwiftUI:
///
/// - **View** — placing a `Color` in a layout tree draws a solid-color fill
///   that is **layout-greedy** (expands to the available space unless a
///   `.frame`/size modifier constrains it).
/// - **Data type** — a `Color` value is passed into style-taking modifiers
///   (`ForegroundStyle`, `Background`, `Border`, `Tint`).
///
/// A literal packs sRGB `0xAARRGGBB`; `Color::token("color.primary")` references
/// a design token the renderer resolves against the active scheme
/// (spec/TOKENS.md) — emitted as the `DESIGN_TOKEN` value type, never a literal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Color {
    /// A literal sRGB color (`0xAARRGGBB`).
    Literal(u32),
    /// A reference to a design token path (e.g. `color.primary`, `dark.color.primary`).
    Token(&'static str),
}

impl Color {
    /// A literal color from a packed `0xAARRGGBB` value.
    pub const fn argb(argb: u32) -> Self {
        Color::Literal(argb)
    }

    /// A reference to a design token path (e.g. `color.primary`).
    pub const fn token(path: &'static str) -> Self {
        Color::Token(path)
    }
}

impl View for Color {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(Component::Color, Vec::new(), BTreeMap::new());
        match self {
            Color::Literal(v) => {
                node.properties.insert(property_id::COLOR, *v);
            }
            Color::Token(path) => {
                node.token_properties
                    .insert(property_id::COLOR, String::from(*path));
            }
        }
        node
    }
}

/// Foreground color modifier (SwiftUI `.foregroundStyle`). `ForegroundStyle(color)`
/// static, `ForegroundStyle(signal)` bound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForegroundStyle {
    color: Reactive<Color>,
}

/// A foreground color (raw or signal).
#[allow(non_snake_case)]
pub fn ForegroundStyle(color: impl IntoReactive<Color>) -> ForegroundStyle {
    ForegroundStyle {
        color: color.into_reactive(),
    }
}

/// Background color (a `Color` value). `Background(color)` static, bound likewise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Background {
    color: Reactive<Color>,
}

/// A background color (raw or signal).
#[allow(non_snake_case)]
pub fn Background(color: impl IntoReactive<Color>) -> Background {
    Background {
        color: color.into_reactive(),
    }
}

/// Accent/tint color (a `TINT` property). Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tint {
    color: Reactive<Color>,
}

/// A tint color (raw or signal).
#[allow(non_snake_case)]
pub fn Tint(color: impl IntoReactive<Color>) -> Tint {
    Tint {
        color: color.into_reactive(),
    }
}

/// The compound `frame` sizing modifier (SwiftUI `frame`).
///
/// Emits `WIDTH`, `HEIGHT`, and optionally `ALIGNMENT` as ordinary
/// `SET_PROPERTY` values. `width`/`height` use the `size::FILL` (-1.0) and
/// `size::HUG_CONTENT` (-2.0) sentinels; `None` leaves that axis to the native
/// renderer. Infinite values (SwiftUI `maxWidth/maxHeight: .infinity`) are
/// normalized to `size::FILL` when applied.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Frame {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub alignment: Option<Align>,
}

impl Frame {
    /// A frame from optional width/height/alignment.
    pub const fn new(width: Option<f32>, height: Option<f32>, alignment: Option<Align>) -> Self {
        Self {
            width,
            height,
            alignment,
        }
    }

    /// A fixed `width` x `height` frame with no alignment.
    pub const fn size(width: f32, height: f32) -> Self {
        Self::new(Some(width), Some(height), None)
    }

    /// A fixed `width` with no height hint.
    pub const fn width(width: f32) -> Self {
        Self::new(Some(width), None, None)
    }

    /// A fixed `height` with no width hint.
    pub const fn height(height: f32) -> Self {
        Self::new(None, Some(height), None)
    }
}

impl ViewModifier for Frame {
    fn apply(&self, node: &mut Node) {
        if let Some(w) = self.width {
            node.properties
                .insert(property_id::WIDTH, fill_or(w).to_bits());
        }
        if let Some(h) = self.height {
            node.properties
                .insert(property_id::HEIGHT, fill_or(h).to_bits());
        }
        if let Some(a) = self.alignment {
            node.properties
                .insert(property_id::ALIGNMENT, (a.value() as f32).to_bits());
        }
    }
}

/// Normalize an infinite size hint (SwiftUI `maxWidth/maxHeight: .infinity`)
/// to the `size::FILL` sentinel; finite values pass through unchanged.
fn fill_or(v: f32) -> f32 {
    if v.is_infinite() {
        pathland_core::size::FILL
    } else {
        v
    }
}

/// Declares which raw pointer events a view wants reported (the `EVENT_LISTENERS`
/// u32 bitmask, e.g. `listener::POINTER_DOWN | listener::POINTER_UP`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerEvents(pub u32);

/// A tap-gesture modifier (SwiftUI `onTapGesture`). Declares the pointer
/// down/up listeners and stores the app-side callback in the node's gesture
/// list.
#[derive(Clone)]
pub struct TapGesture(Rc<RefCell<dyn FnMut() + 'static>>);

impl TapGesture {
    /// A tap gesture invoking `handler` when a tap is recognized.
    pub fn new(handler: impl FnMut() + 'static) -> Self {
        TapGesture(Rc::new(RefCell::new(handler)))
    }
}

impl PartialEq for TapGesture {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl core::fmt::Debug for TapGesture {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("TapGesture(..)")
    }
}

impl ViewModifier for Padding {
    fn apply(&self, node: &mut Node) {
        apply_length(node, property_id::PADDING, &self.value);
    }
}

impl ViewModifier for FontSize {
    fn apply(&self, node: &mut Node) {
        apply_length(node, property_id::FONT_SIZE, &self.value);
    }
}

impl ViewModifier for ForegroundStyle {
    fn apply(&self, node: &mut Node) {
        reactive_color(node, property_id::COLOR, &self.color);
    }
}

impl ViewModifier for Background {
    fn apply(&self, node: &mut Node) {
        reactive_color(node, property_id::BACKGROUND_COLOR, &self.color);
    }
}

impl ViewModifier for Tint {
    fn apply(&self, node: &mut Node) {
        reactive_color(node, property_id::TINT, &self.color);
    }
}

impl ViewModifier for PointerEvents {
    fn apply(&self, node: &mut Node) {
        // OR into any existing mask so multiple modifiers compose.
        let existing = node
            .properties
            .get(&property_id::EVENT_LISTENERS)
            .copied()
            .unwrap_or(0);
        node.properties
            .insert(property_id::EVENT_LISTENERS, existing | self.0);
    }
}

impl ViewModifier for TapGesture {
    fn apply(&self, node: &mut Node) {
        // Declare the raw pointer listeners the renderer must attach, then store
        // the callback in the app-side gesture list.
        let existing = node
            .properties
            .get(&property_id::EVENT_LISTENERS)
            .copied()
            .unwrap_or(0);
        node.properties.insert(
            property_id::EVENT_LISTENERS,
            existing | pathland_core::listener::POINTER_DOWN | pathland_core::listener::POINTER_UP,
        );
        node.gestures.push(Gesture::Tap(self.0.clone()));
    }
}

/// Opacity (0..1). `.opacity(_:)`. Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opacity {
    value: Reactive<f32>,
}

/// An opacity value (raw or signal).
#[allow(non_snake_case)]
pub fn Opacity(value: impl IntoReactive<f32>) -> Opacity {
    Opacity {
        value: value.into_reactive(),
    }
}

/// Hidden (SwiftUI `.hidden()`); sets `VISIBLE` = 0.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Hidden;

/// Selected state (semantic `SELECTED`). Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Selected {
    value: Reactive<bool>,
}

/// A selected-state value (`true`/`false` or a bound signal).
#[allow(non_snake_case)]
pub fn Selected(value: impl IntoReactive<bool>) -> Selected {
    Selected {
        value: value.into_reactive(),
    }
}

/// Border (SwiftUI `.border(color:width:)`), raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    color: Reactive<Color>,
    width: LengthValue,
}

impl Border {
    /// A border from a color and width (color raw/signal; width raw/signal/token).
    pub fn new(color: impl IntoReactive<Color>, width: impl IntoLength) -> Self {
        Self {
            color: color.into_reactive(),
            width: width.into_length(),
        }
    }
}

/// Corner radius (SwiftUI `.cornerRadius(_:)`). Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CornerRadius {
    value: LengthValue,
}

/// A corner radius value (raw, signal, or token).
#[allow(non_snake_case)]
pub fn CornerRadius(value: impl IntoLength) -> CornerRadius {
    CornerRadius {
        value: value.into_length(),
    }
}

/// Font weight (100–900). `.fontWeight(_:)`. Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontWeight {
    value: Reactive<f32>,
}

/// A font weight value (raw or signal).
#[allow(non_snake_case)]
pub fn FontWeight(value: impl IntoReactive<f32>) -> FontWeight {
    FontWeight {
        value: value.into_reactive(),
    }
}

/// Line limit (0 = unlimited). `.lineLimit(_:)`. Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineLimit {
    value: Reactive<u32>,
}

/// A line limit value (raw or signal).
#[allow(non_snake_case)]
pub fn LineLimit(value: impl IntoReactive<u32>) -> LineLimit {
    LineLimit {
        value: value.into_reactive(),
    }
}

/// Text alignment (0=Leading, 1=Center, 2=Trailing). Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextAlignment {
    value: Reactive<u8>,
}

/// A text alignment value (raw or signal).
#[allow(non_snake_case)]
pub fn TextAlignment(value: impl IntoReactive<u8>) -> TextAlignment {
    TextAlignment {
        value: value.into_reactive(),
    }
}

/// Truncation mode (0=Head, 1=Middle, 2=Tail). Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TruncationMode {
    value: Reactive<u8>,
}

/// A truncation mode value (raw or signal).
#[allow(non_snake_case)]
pub fn TruncationMode(value: impl IntoReactive<u8>) -> TruncationMode {
    TruncationMode {
        value: value.into_reactive(),
    }
}

/// Post-layout translation. `.offset(x:y:)`. Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Offset {
    x: Reactive<f32>,
    y: Reactive<f32>,
}

impl Offset {
    /// An offset from x and y (each raw or signal).
    pub fn new(x: impl IntoReactive<f32>, y: impl IntoReactive<f32>) -> Self {
        Self {
            x: x.into_reactive(),
            y: y.into_reactive(),
        }
    }
}

/// Absolute position within the parent. `.position(x:y:)`. Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    x: Reactive<f32>,
    y: Reactive<f32>,
}

impl Position {
    /// A position from x and y (each raw or signal).
    pub fn new(x: impl IntoReactive<f32>, y: impl IntoReactive<f32>) -> Self {
        Self {
            x: x.into_reactive(),
            y: y.into_reactive(),
        }
    }
}

/// Z-index. `.zIndex(_:)`. Raw or signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZIndex {
    value: Reactive<f32>,
}

/// A z-index value (raw or signal).
#[allow(non_snake_case)]
pub fn ZIndex(value: impl IntoReactive<f32>) -> ZIndex {
    ZIndex {
        value: value.into_reactive(),
    }
}

impl ViewModifier for Opacity {
    fn apply(&self, node: &mut Node) {
        reactive_f32(node, property_id::OPACITY, &self.value);
    }
}

impl ViewModifier for Hidden {
    fn apply(&self, node: &mut Node) {
        node.properties.insert(property_id::VISIBLE, 0);
    }
}

impl ViewModifier for Selected {
    fn apply(&self, node: &mut Node) {
        match &self.value {
            Reactive::Static(value) => {
                node.properties
                    .insert(property_id::SELECTED, u32::from(*value));
                node.property_bindings.remove(&property_id::SELECTED);
            }
            Reactive::Signal(id) => {
                node.properties.remove(&property_id::SELECTED);
                node.property_bindings.insert(property_id::SELECTED, *id);
            }
        }
    }
}

impl ViewModifier for Border {
    fn apply(&self, node: &mut Node) {
        reactive_color(node, property_id::BORDER_COLOR, &self.color);
        apply_length(node, property_id::BORDER_WIDTH, &self.width);
    }
}

impl ViewModifier for CornerRadius {
    fn apply(&self, node: &mut Node) {
        apply_length(node, property_id::BORDER_RADIUS, &self.value);
    }
}

impl ViewModifier for FontWeight {
    fn apply(&self, node: &mut Node) {
        reactive_f32(node, property_id::FONT_WEIGHT, &self.value);
    }
}

impl ViewModifier for LineLimit {
    fn apply(&self, node: &mut Node) {
        reactive_u32(node, property_id::LINE_LIMIT, &self.value);
    }
}

impl ViewModifier for TextAlignment {
    fn apply(&self, node: &mut Node) {
        reactive_enum(node, property_id::TEXT_ALIGNMENT, &self.value);
    }
}

impl ViewModifier for TruncationMode {
    fn apply(&self, node: &mut Node) {
        reactive_enum(node, property_id::TRUNCATION_MODE, &self.value);
    }
}

impl ViewModifier for Offset {
    fn apply(&self, node: &mut Node) {
        reactive_f32(node, property_id::OFFSET_X, &self.x);
        reactive_f32(node, property_id::OFFSET_Y, &self.y);
    }
}

impl ViewModifier for Position {
    fn apply(&self, node: &mut Node) {
        reactive_f32(node, property_id::POSITION_X, &self.x);
        reactive_f32(node, property_id::POSITION_Y, &self.y);
    }
}

impl ViewModifier for ZIndex {
    fn apply(&self, node: &mut Node) {
        reactive_f32(node, property_id::Z_INDEX, &self.value);
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Build a plain node (no text/gesture/bindings) for a component.
fn plain_node(component: Component, children: Vec<Node>, properties: BTreeMap<u16, u32>) -> Node {
    Node {
        id: 0,
        component,
        children,
        properties,
        string_properties: BTreeMap::new(),
        list_properties: BTreeMap::new(),
        token_properties: BTreeMap::new(),
        text_binding: None,
        markdown_text: false,
        attributed_text: None,
        attributed_binding: None,
        property_bindings: BTreeMap::new(),
        string_bindings: BTreeMap::new(),
        media_controller: None,
        gestures: Vec::new(),
        lazy_keys: Vec::new(),
        lazy_ids: None,
    }
}

/// Apply a color-taking style property: a literal packs as the `COLOR` value
/// type; a `Color::token(..)` reference rides the `DESIGN_TOKEN` value type.
fn apply_color(node: &mut Node, prop: u16, color: Color) {
    match color {
        Color::Literal(v) => {
            node.properties.insert(prop, v);
        }
        Color::Token(path) => {
            node.token_properties.insert(prop, String::from(path));
        }
    }
}

fn build_children(children: &[Box<dyn View>], env: &mut Environment) -> Vec<Node> {
    children.iter().map(|c| c.build_env(env)).collect()
}

// --- two-way binding sinks (app-side; never serialized) --------------------

fn text_sink(signal: WritableSignal<String>) -> pathland_engine::TextInputHandler {
    Rc::new(RefCell::new(move |value: &str| {
        signal.set(String::from(value));
    }))
}

fn value_sink_f32(signal: WritableSignal<f32>) -> pathland_engine::ValueInputHandler {
    Rc::new(RefCell::new(move |value: f32| {
        signal.set(value);
    }))
}

fn value_sink_bool(signal: WritableSignal<bool>) -> pathland_engine::ValueInputHandler {
    Rc::new(RefCell::new(move |value: f32| {
        signal.set(value > 0.0);
    }))
}

/// Mark a node as value/text/date bound (the renderer's event gate).
fn mark_binding(node: &mut Node) {
    node.properties.insert(property_id::BINDING_ID, 1);
}

/// Bind a text control's value to a signal (two-way).
fn bind_text(node: &mut Node, signal: WritableSignal<String>) {
    node.text_binding = Some(signal.id());
    mark_binding(node);
    node.gestures.push(Gesture::TextInput(text_sink(signal)));
}

/// Bind an f32-valued property (`VALUE`) to a signal (two-way).
fn bind_value_f32(node: &mut Node, prop: u16, signal: WritableSignal<f32>) {
    let initial = signal.get().unwrap_or(0.0);
    node.properties.insert(prop, initial.to_bits());
    node.property_bindings.insert(prop, signal.id());
    mark_binding(node);
    node.gestures.push(Gesture::ValueInput(value_sink_f32(signal)));
}

/// Bind a bool-valued property (`SELECTED`) to a signal (two-way).
fn bind_value_bool(node: &mut Node, prop: u16, signal: WritableSignal<bool>) {
    let initial = signal.get().unwrap_or(false);
    node.properties.insert(prop, if initial { 1 } else { 0 });
    node.property_bindings.insert(prop, signal.id());
    mark_binding(node);
    node.gestures.push(Gesture::ValueInput(value_sink_bool(signal)));
}

// ---------------------------------------------------------------------------
// Primitives
// ---------------------------------------------------------------------------

/// A text leaf.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Text {
    config: TextConfig,
}

/// [`Text`] values.
#[derive(Debug, Clone, PartialEq)]
pub struct TextConfig {
    /// The static text content.
    pub text: String,
    /// A signal the text binds to (overrides `text` when set).
    pub binding: Option<SignalId>,
    /// Parse the text as inline Markdown during emission (default `true`).
    pub markdown: bool,
    /// Static attributed text (style runs + links). Overrides `text` on the wire.
    pub attributed: Option<pathland_core::AttributedString>,
    /// A signal the attributed text binds to (overrides `attributed` when set).
    pub attributed_binding: Option<SignalId>,
}

impl Default for TextConfig {
    fn default() -> Self {
        Self {
            text: String::new(),
            binding: None,
            markdown: true,
            attributed: None,
            attributed_binding: None,
        }
    }
}

impl TextConfig {
    /// Set the static text content (parsed as inline Markdown).
    pub fn text(&mut self, text: impl Into<String>) -> &mut Self {
        self.text = text.into();
        self.binding = None;
        self.markdown = true;
        self.attributed = None;
        self.attributed_binding = None;
        self
    }

    /// Set literal text content (no Markdown parsing).
    pub fn plain_text(&mut self, text: impl Into<String>) -> &mut Self {
        self.text = text.into();
        self.binding = None;
        self.markdown = false;
        self.attributed = None;
        self.attributed_binding = None;
        self
    }

    /// Bind the text to a signal (parsed as inline Markdown on change).
    pub fn text_signal(&mut self, signal: impl IntoSignalId) -> &mut Self {
        self.binding = Some(signal.into_signal_id());
        self.markdown = true;
        self.attributed = None;
        self.attributed_binding = None;
        self
    }

    /// Bind literal text to a signal (no Markdown parsing).
    pub fn plain_signal(&mut self, signal: impl IntoSignalId) -> &mut Self {
        self.binding = Some(signal.into_signal_id());
        self.markdown = false;
        self.attributed = None;
        self.attributed_binding = None;
        self
    }

    /// Set attributed text (clears plain text/binding; keeps the plain text as
    /// the fallback).
    pub fn attributed(&mut self, value: impl Into<pathland_core::AttributedString>) -> &mut Self {
        let value = value.into();
        self.text = String::from(value.text());
        self.binding = None;
        self.markdown = false;
        self.attributed = Some(value);
        self.attributed_binding = None;
        self
    }

    /// Bind the attributed text to a signal (re-emits `SET_ATTRIBUTED_TEXT`).
    pub fn attributed_signal(&mut self, signal: impl IntoSignalId) -> &mut Self {
        self.attributed_binding = Some(signal.into_signal_id());
        self.binding = None;
        self.markdown = false;
        self.attributed = None;
        self
    }

    /// Parse inline Markdown into attributed text explicitly.
    pub fn markdown(&mut self, input: &str) -> &mut Self {
        match pathland_markdown::parse(input) {
            Some(value) => {
                self.attributed(value);
            }
            None => {
                self.text(input);
            }
        }
        self
    }
}

impl Text {
    /// A text node with the given content, parsed as inline Markdown.
    pub fn new(text: &str) -> Self {
        let mut config = TextConfig::default();
        config.text(text);
        Self { config }
    }

    /// A text node whose content is literal (no Markdown parsing).
    pub fn plain(text: &str) -> Self {
        let mut config = TextConfig::default();
        config.plain_text(text);
        Self { config }
    }

    /// A text node with attributed content.
    pub fn attributed(value: impl Into<pathland_core::AttributedString>) -> Self {
        let mut config = TextConfig::default();
        config.attributed(value);
        Self { config }
    }

    /// A text node parsed from inline Markdown (explicit form of the default).
    pub fn markdown(input: &str) -> Self {
        let mut config = TextConfig::default();
        config.markdown(input);
        Self { config }
    }

    /// A text node bound to a literal string signal (no Markdown parsing).
    pub fn plain_signal(signal: impl IntoSignalId) -> Self {
        let mut config = TextConfig::default();
        config.plain_signal(signal);
        Self { config }
    }
}

impl Configurable for Text {
    type Config = TextConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl View for Text {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(
            Component::Text {
                text: self.config.text.clone(),
            },
            Vec::new(),
            BTreeMap::new(),
        );
        node.text_binding = self.config.binding;
        node.markdown_text = self.config.markdown && self.config.attributed.is_none();
        node.attributed_text = self.config.attributed.clone();
        node.attributed_binding = self.config.attributed_binding;
        node
    }
}

view_statics!(Text);

/// An image view.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Image {
    config: ImageConfig,
}

/// [`Image`] values.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImageConfig {
    /// The image source (a path or name; emits `IMAGE_SOURCE`).
    pub source: String,
}

impl ImageConfig {
    /// Set the image source.
    pub fn source(&mut self, source: impl Into<String>) -> &mut Self {
        self.source = source.into();
        self
    }
}

impl Image {
    /// An image from a source path/name.
    pub fn new(source: &str) -> Self {
        let mut config = ImageConfig::default();
        config.source(source);
        Self { config }
    }
}

impl Configurable for Image {
    type Config = ImageConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl View for Image {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(Component::Image, Vec::new(), BTreeMap::new());
        if !self.config.source.is_empty() {
            node.string_properties
                .insert(property_id::IMAGE_SOURCE, self.config.source.clone());
        }
        node
    }
}

view_statics!(Image);

/// A free `Image` constructor (shorthand for [`Image::new`]).
pub fn image(source: &str) -> Image {
    Image::new(source)
}

/// A video playback **surface** over a [`MediaController`] (spec/MEDIA.md).
///
/// The surface renders the controller's video output and gets renderer-native
/// controls by default; a custom control surface is supplied with a modifier or
/// by composing the app's own views over the controller's signals. Audio has no
/// view — use [`MediaControllerExt::attach`] plus ordinary views.
///
/// ```
/// use std::rc::Rc;
/// use pathland_view::{vstack, text, Engine, MediaController, MediaControllerExt, Video, View};
///
/// let engine = Engine::new();
/// let player = Rc::new(MediaController::with_source(&engine.runtime(), "/assets/clip.mp4"));
/// let node = vstack![player.attach(), Video::new(player.clone())].build();
/// # let _ = node;
/// ```
#[derive(Debug, Clone, Default)]
pub struct Video {
    config: VideoConfig,
}

/// [`Video`] values.
#[derive(Debug, Clone, Default)]
pub struct VideoConfig {
    /// The controller whose output this surface renders.
    pub controller: Option<Rc<MediaController>>,
}

impl VideoConfig {
    /// Set the controller this surface renders.
    pub fn controller(&mut self, controller: Rc<MediaController>) -> &mut Self {
        self.controller = Some(controller);
        self
    }
}

impl Video {
    /// A video surface rendering `controller`'s output.
    pub fn new(controller: Rc<MediaController>) -> Self {
        let mut config = VideoConfig::default();
        config.controller(controller);
        Self { config }
    }
}

impl Configurable for Video {
    type Config = VideoConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

// @ref spec/MEDIA.md#3-the-video-surface--video-0x0a [implements]
impl View for Video {
    fn build_env(&self, env: &mut Environment) -> Node {
        let mut node = plain_node(Component::Video, Vec::new(), BTreeMap::new());
        if let Some(controller) = &self.config.controller {
            // The surface only references the controller: `assign_ids` links its
            // `MEDIA_CONTROLLER_ID` once the controller node has its (pinned) id.
            node.media_controller = Some(MediaControllerRef::new(controller.clone()));
        }
        // The active style may supply the surface's content (Composite Override
        // Mode, spec DSL.md §5.7): the control keeps the `VIDEO` component and the
        // media binding, the style adds the control UI as the single child.
        let style = env.video_style();
        let config = VideoStyleConfig {
            controller: self.config.controller.clone(),
        };
        if let Some(content) = style.make_body(&config) {
            node.children.push(content.build_env(env));
        }
        node
    }
}

view_statics!(Video);

/// A free `Video` surface constructor (shorthand for [`Video::new`]).
pub fn video(controller: Rc<MediaController>) -> Video {
    Video::new(controller)
}

/// The authoring surface for a [`MediaController`].
///
/// Unlike the core views a controller is a **state object**, so it has no
/// `modifiers`/`children`; the DSL entry point is [`MediaControllerExt::attach`],
/// which materializes the controller's non-visual `MEDIA_CONTROLLER` node.
// @ref spec/MEDIA.md#22-layout-must [implements] — Explicit attachment keeps lifetime outside swapping branches
pub trait MediaControllerExt {
    /// A **non-visual marker** that materializes this controller's
    /// `MEDIA_CONTROLLER` node in the tree. A [`Video`] surface references the
    /// controller automatically; a purely **audio** playback has no surface, so
    /// place this marker once in the tree — outside any swapping branch — and it
    /// renders nothing and takes no space:
    ///
    /// ```
    /// use std::rc::Rc;
    /// use pathland_view::{vstack, text, Engine, MediaController, MediaControllerExt, View};
    ///
    /// let engine = Engine::new();
    /// let player = Rc::new(MediaController::with_source(&engine.runtime(), "/assets/track1.mp3"));
    /// player.play();
    /// let node = vstack![player.attach(), text("now playing")].build();
    /// # let _ = node;
    /// ```
    fn attach(self: &Rc<Self>) -> MediaControllerAttach;
}

impl MediaControllerExt for MediaController {
    fn attach(self: &Rc<Self>) -> MediaControllerAttach {
        MediaControllerAttach(Rc::clone(self))
    }
}

/// The non-visual node materializing a controller (see
/// [`MediaControllerExt::attach`]).
#[derive(Debug, Clone)]
pub struct MediaControllerAttach(Rc<MediaController>);

impl PartialEq for MediaControllerAttach {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl View for MediaControllerAttach {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let controller = &self.0;
        let mut node = plain_node(Component::MediaController, Vec::new(), BTreeMap::new());
        node.media_controller = Some(MediaControllerRef::new(Rc::clone(controller)));
        // The transport: commands as (reactive) properties, the resource as a
        // reactive STRING property (a track change re-emits only `MEDIA_SOURCE`).
        node.string_bindings
            .insert(property_id::MEDIA_SOURCE, controller.source_signal().id());
        node.string_properties.insert(
            property_id::MEDIA_SOURCE,
            controller.source_signal().get().unwrap_or_default(),
        );
        node.property_bindings.insert(
            property_id::PLAYBACK_STATE,
            controller.playing_signal().id(),
        );
        node.property_bindings
            .insert(property_id::MEDIA_POSITION, controller.position_signal().id());
        node.property_bindings
            .insert(property_id::MEDIA_VOLUME, controller.volume_signal().id());
        node.property_bindings
            .insert(property_id::MEDIA_MUTED, controller.muted_signal().id());
        node.property_bindings
            .insert(property_id::MEDIA_LOOP, controller.looping_signal().id());
        node.property_bindings
            .insert(property_id::MEDIA_RATE, controller.rate_signal().id());
        node
    }
}

/// The canonical icon vocabulary for [`Icon`] (mirrors
/// `pathland_core::constants::icon`, spec/ICONS.md). Each renderer maps a name
/// to its native icon set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconName {
    Home,
    Settings,
    Search,
    Menu,
    Close,
    Cloud,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    ChevronDown,
    ArrowLeft,
    ArrowRight,
    Add,
    Remove,
    Check,
    Edit,
    Delete,
    Save,
    Share,
    Download,
    Upload,
    Refresh,
    Play,
    Pause,
    Stop,
    SkipBack,
    SkipForward,
    Volume,
    VolumeMute,
    Shuffle,
    Repeat,
    Info,
    Warning,
    Error,
    Success,
    Heart,
    Star,
    Sun,
    Moon,
    User,
    Users,
    Lock,
    Logout,
    Bell,
    Folder,
    File,
    Image,
    Music,
    Grid,
    List,
    Filter,
}

impl IconName {
    /// The canonical `ICON_NAME` value.
    pub const fn canonical(self) -> &'static str {
        match self {
            IconName::Home => pathland_core::icon::HOME,
            IconName::Settings => pathland_core::icon::SETTINGS,
            IconName::Search => pathland_core::icon::SEARCH,
            IconName::Menu => pathland_core::icon::MENU,
            IconName::Close => pathland_core::icon::CLOSE,
            IconName::Cloud => pathland_core::icon::CLOUD,
            IconName::ChevronLeft => pathland_core::icon::CHEVRON_LEFT,
            IconName::ChevronRight => pathland_core::icon::CHEVRON_RIGHT,
            IconName::ChevronUp => pathland_core::icon::CHEVRON_UP,
            IconName::ChevronDown => pathland_core::icon::CHEVRON_DOWN,
            IconName::ArrowLeft => pathland_core::icon::ARROW_LEFT,
            IconName::ArrowRight => pathland_core::icon::ARROW_RIGHT,
            IconName::Add => pathland_core::icon::ADD,
            IconName::Remove => pathland_core::icon::REMOVE,
            IconName::Check => pathland_core::icon::CHECK,
            IconName::Edit => pathland_core::icon::EDIT,
            IconName::Delete => pathland_core::icon::DELETE,
            IconName::Save => pathland_core::icon::SAVE,
            IconName::Share => pathland_core::icon::SHARE,
            IconName::Download => pathland_core::icon::DOWNLOAD,
            IconName::Upload => pathland_core::icon::UPLOAD,
            IconName::Refresh => pathland_core::icon::REFRESH,
            IconName::Play => pathland_core::icon::PLAY,
            IconName::Pause => pathland_core::icon::PAUSE,
            IconName::Stop => pathland_core::icon::STOP,
            IconName::SkipBack => pathland_core::icon::SKIP_BACK,
            IconName::SkipForward => pathland_core::icon::SKIP_FORWARD,
            IconName::Volume => pathland_core::icon::VOLUME,
            IconName::VolumeMute => pathland_core::icon::VOLUME_MUTE,
            IconName::Shuffle => pathland_core::icon::SHUFFLE,
            IconName::Repeat => pathland_core::icon::REPEAT,
            IconName::Info => pathland_core::icon::INFO,
            IconName::Warning => pathland_core::icon::WARNING,
            IconName::Error => pathland_core::icon::ERROR,
            IconName::Success => pathland_core::icon::SUCCESS,
            IconName::Heart => pathland_core::icon::HEART,
            IconName::Star => pathland_core::icon::STAR,
            IconName::Sun => pathland_core::icon::SUN,
            IconName::Moon => pathland_core::icon::MOON,
            IconName::User => pathland_core::icon::USER,
            IconName::Users => pathland_core::icon::USERS,
            IconName::Lock => pathland_core::icon::LOCK,
            IconName::Logout => pathland_core::icon::LOGOUT,
            IconName::Bell => pathland_core::icon::BELL,
            IconName::Folder => pathland_core::icon::FOLDER,
            IconName::File => pathland_core::icon::FILE,
            IconName::Image => pathland_core::icon::IMAGE,
            IconName::Music => pathland_core::icon::MUSIC,
            IconName::Grid => pathland_core::icon::GRID,
            IconName::List => pathland_core::icon::LIST,
            IconName::Filter => pathland_core::icon::FILTER,
        }
    }
}

/// A semantic icon (the `ICON` primitive).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Icon {
    config: IconConfig,
}

/// [`Icon`] values.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IconConfig {
    /// The canonical `ICON_NAME`.
    pub name: &'static str,
}

impl IconConfig {
    /// Set the icon name.
    pub fn name(&mut self, name: IconName) -> &mut Self {
        self.name = name.canonical();
        self
    }
}

impl Icon {
    /// A semantic icon from the canonical catalog.
    pub fn new(name: IconName) -> Self {
        let mut config = IconConfig::default();
        config.name(name);
        Self { config }
    }
}

impl Configurable for Icon {
    type Config = IconConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl View for Icon {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(Component::Icon, Vec::new(), BTreeMap::new());
        if !self.config.name.is_empty() {
            node.string_properties
                .insert(property_id::ICON_NAME, String::from(self.config.name));
        }
        node
    }
}

view_statics!(Icon);

/// A semantic icon (shorthand for [`Icon::new`]).
pub fn icon(name: IconName) -> Icon {
    Icon::new(name)
}

/// A vector geometry of a given [`ShapeKind`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Shape(pub ShapeKind);

impl Shape {
    /// A shape of the given kind.
    pub const fn new(kind: ShapeKind) -> Self {
        Shape(kind)
    }
}

impl View for Shape {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut p = BTreeMap::new();
        p.insert(property_id::SHAPE_KIND, (self.0.value() as f32).to_bits());
        plain_node(Component::Shape, Vec::new(), p)
    }
}

/// A named rectangle shape.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rectangle;
/// A named circle shape.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Circle;
/// A named capsule shape.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Capsule;
/// A named ellipse shape.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Ellipse;

impl View for Rectangle {
    fn build_env(&self, _env: &mut Environment) -> Node {
        Shape(ShapeKind::Rectangle).build_env(_env)
    }
}
impl View for Circle {
    fn build_env(&self, _env: &mut Environment) -> Node {
        Shape(ShapeKind::Circle).build_env(_env)
    }
}
impl View for Capsule {
    fn build_env(&self, _env: &mut Environment) -> Node {
        Shape(ShapeKind::Capsule).build_env(_env)
    }
}
impl View for Ellipse {
    fn build_env(&self, _env: &mut Environment) -> Node {
        Shape(ShapeKind::Ellipse).build_env(_env)
    }
}

/// A separator line.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Divider;

impl View for Divider {
    fn build_env(&self, _env: &mut Environment) -> Node {
        plain_node(Component::Divider, Vec::new(), BTreeMap::new())
    }
}

/// A flexible spacer (shorthand for [`Spacer`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Spacer;

impl View for Spacer {
    fn build_env(&self, _env: &mut Environment) -> Node {
        plain_node(Component::Spacer, Vec::new(), BTreeMap::new())
    }
}

/// A flexible spacer (shorthand for [`Spacer`]).
pub fn spacer() -> Spacer {
    Spacer
}

/// Determinate progress (fraction) or an activity indicator.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ProgressView {
    config: ProgressViewConfig,
}

/// [`ProgressView`] values.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ProgressViewConfig {
    /// `Some(fraction)` for determinate progress; `None` = indeterminate. Raw or signal.
    pub value: Option<Reactive<f32>>,
}

impl ProgressViewConfig {
    /// Set the determinate fraction (0..1), raw or signal.
    pub fn value(&mut self, value: impl IntoReactive<f32>) -> &mut Self {
        self.value = Some(value.into_reactive());
        self
    }
}

impl View for ProgressView {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(Component::ProgressView, Vec::new(), BTreeMap::new());
        match &self.config.value {
            Some(v) => reactive_f32(&mut node, property_id::PROGRESS, v),
            None => {
                node.properties.insert(property_id::IS_INDETERMINATE, 1);
            }
        }
        node
    }
}

impl Configurable for ProgressView {
    type Config = ProgressViewConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

view_statics!(ProgressView);

/// A range meter.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Gauge {
    config: GaugeConfig,
}

/// [`Gauge`] values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GaugeConfig {
    /// The current value (raw or signal).
    pub value: Reactive<f32>,
    /// The range minimum (raw or signal).
    pub min: Reactive<f32>,
    /// The range maximum (raw or signal).
    pub max: Reactive<f32>,
}

impl Default for GaugeConfig {
    fn default() -> Self {
        Self {
            value: Reactive::Static(0.0),
            min: Reactive::Static(0.0),
            max: Reactive::Static(0.0),
        }
    }
}

impl GaugeConfig {
    pub fn value(&mut self, value: impl IntoReactive<f32>) -> &mut Self {
        self.value = value.into_reactive();
        self
    }
    pub fn min(&mut self, min: impl IntoReactive<f32>) -> &mut Self {
        self.min = min.into_reactive();
        self
    }
    pub fn max(&mut self, max: impl IntoReactive<f32>) -> &mut Self {
        self.max = max.into_reactive();
        self
    }
}

impl View for Gauge {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(Component::Gauge, Vec::new(), BTreeMap::new());
        reactive_f32(&mut node, property_id::VALUE, &self.config.value);
        reactive_f32(&mut node, property_id::MIN_VALUE, &self.config.min);
        reactive_f32(&mut node, property_id::MAX_VALUE, &self.config.max);
        node
    }
}

impl Configurable for Gauge {
    type Config = GaugeConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

view_statics!(Gauge);

// ---------------------------------------------------------------------------
// Layout containers
// ---------------------------------------------------------------------------

container_debug!(VStack);
/// A vertical stack.
#[derive(Default)]
pub struct VStack {
    config: StackConfig,
    children: Vec<Box<dyn View>>,
}

/// Stack values (`VStack`/`HStack`/`LazyVStack`/`LazyHStack`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StackConfig {
    /// Cross-axis alignment.
    pub alignment: Option<Align>,
    /// Main-axis gap (raw, signal, or token).
    pub spacing: Option<LengthValue>,
}

impl StackConfig {
    /// Set the cross-axis alignment.
    pub fn alignment(&mut self, alignment: Align) -> &mut Self {
        self.alignment = Some(alignment);
        self
    }
    /// Set the main-axis gap (raw, signal, or token; a signal re-emits only `SPACING`).
    pub fn spacing(&mut self, spacing: impl IntoLength) -> &mut Self {
        self.spacing = Some(spacing.into_length());
        self
    }
}

impl VStack {
    /// An empty vertical stack.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Configurable for VStack {
    type Config = StackConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl Children for VStack {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for VStack {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut p = BTreeMap::new();
        if let Some(a) = self.config.alignment {
            p.insert(property_id::ALIGNMENT, (a.value() as f32).to_bits());
        }
        let mut node = plain_node(Component::VStack, build_children(&self.children, _env), p);
        if let Some(s) = self.config.spacing {
            apply_length(&mut node, property_id::SPACING, &s);
        }
        node
    }
}

view_statics!(VStack);
children_static!(VStack);

container_debug!(HStack);
/// A horizontal stack.
#[derive(Default)]
pub struct HStack {
    config: StackConfig,
    children: Vec<Box<dyn View>>,
}

impl HStack {
    /// An empty horizontal stack.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Configurable for HStack {
    type Config = StackConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl Children for HStack {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for HStack {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut p = BTreeMap::new();
        if let Some(a) = self.config.alignment {
            p.insert(property_id::ALIGNMENT, (a.value() as f32).to_bits());
        }
        let mut node = plain_node(Component::HStack, build_children(&self.children, _env), p);
        if let Some(s) = self.config.spacing {
            apply_length(&mut node, property_id::SPACING, &s);
        }
        node
    }
}

view_statics!(HStack);
children_static!(HStack);

container_debug!(ZStack);
/// An overlapping stack.
#[derive(Default)]
pub struct ZStack {
    config: StackConfig,
    children: Vec<Box<dyn View>>,
}

impl ZStack {
    /// An empty overlapping stack.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Configurable for ZStack {
    type Config = StackConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl Children for ZStack {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for ZStack {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut p = BTreeMap::new();
        if let Some(a) = self.config.alignment {
            p.insert(property_id::ALIGNMENT, (a.value() as f32).to_bits());
        }
        plain_node(Component::ZStack, build_children(&self.children, _env), p)
    }
}

view_statics!(ZStack);
children_static!(ZStack);

container_debug!(Grid);
/// A static grid.
#[derive(Default)]
pub struct Grid {
    config: GridConfig,
    children: Vec<Box<dyn View>>,
}

/// Grid values (`Grid`/`LazyVGrid`/`LazyHGrid`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GridConfig {
    /// Fixed column count (`GRID_COLUMNS`, raw or signal).
    pub columns: Option<Reactive<f32>>,
    /// Fixed row count (`GRID_ROWS`, raw or signal).
    pub rows: Option<Reactive<f32>>,
    /// Cross-axis alignment.
    pub alignment: Option<Align>,
    /// Main-axis gap (raw, signal, or token).
    pub spacing: Option<LengthValue>,
}

impl GridConfig {
    pub fn columns(&mut self, columns: impl IntoReactive<f32>) -> &mut Self {
        self.columns = Some(columns.into_reactive());
        self
    }
    pub fn rows(&mut self, rows: impl IntoReactive<f32>) -> &mut Self {
        self.rows = Some(rows.into_reactive());
        self
    }
    pub fn alignment(&mut self, alignment: Align) -> &mut Self {
        self.alignment = Some(alignment);
        self
    }
    pub fn spacing(&mut self, spacing: impl IntoLength) -> &mut Self {
        self.spacing = Some(spacing.into_length());
        self
    }
}

fn grid_apply(config: &GridConfig, node: &mut Node) {
    if let Some(c) = config.columns {
        reactive_f32(node, property_id::GRID_COLUMNS, &c);
    }
    if let Some(r) = config.rows {
        reactive_f32(node, property_id::GRID_ROWS, &r);
    }
    if let Some(a) = config.alignment {
        node.properties
            .insert(property_id::ALIGNMENT, (a.value() as f32).to_bits());
    }
    if let Some(s) = config.spacing {
        apply_length(node, property_id::SPACING, &s);
    }
}

impl Grid {
    /// An empty grid.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Configurable for Grid {
    type Config = GridConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl Children for Grid {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for Grid {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(
            Component::Grid,
            build_children(&self.children, _env),
            BTreeMap::new(),
        );
        grid_apply(&self.config, &mut node);
        node
    }
}

view_statics!(Grid);
children_static!(Grid);

container_debug!(ScrollView);
/// A scrollable container.
#[derive(Default)]
pub struct ScrollView {
    axis: ScrollAxis,
    children: Vec<Box<dyn View>>,
}

impl ScrollView {
    /// An empty scroll view (vertical axis).
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the scroll axis (`Vertical` by default).
    pub fn axis(mut self, axis: ScrollAxis) -> Self {
        self.axis = axis;
        self
    }

    /// A horizontally scrolling view.
    pub fn horizontal() -> Self {
        Self {
            axis: ScrollAxis::Horizontal,
            children: Vec::new(),
        }
    }
}

impl Children for ScrollView {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for ScrollView {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut p = BTreeMap::new();
        if self.axis != ScrollAxis::Vertical {
            p.insert(
                property_id::SCROLL_AXIS,
                (self.axis.value() as f32).to_bits(),
            );
        }
        plain_node(
            Component::ScrollView,
            build_children(&self.children, _env),
            p,
        )
    }
}

children_static!(ScrollView);

// @ref spec/DSL.md#list-composite [implements] — the List composite
/// A SwiftUI-shaped list composite: `ScrollView + LazyVStack` of rows styled by
/// the active [`ListStyle`] (spec/DSL.md §List).
///
/// With a `ForEach` child the list is windowed; the `ForEach` must declare
/// `item_extent`/`item_extents` because the style adds row chrome. Without a
/// lazy source the list is eager.
#[derive(Default)]
pub struct List {
    children: Vec<Box<dyn View>>,
}

impl List {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Children for List {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

fn finish_list(style: &dyn ListStyle, rows: Node) -> Node {
    let mut scroll = plain_node(Component::ScrollView, vec![rows], BTreeMap::new());
    let background = style
        .viewport_background()
        .unwrap_or_else(|| Color::token("list.background"));
    Background(background).apply(&mut scroll);
    scroll
}

fn build_lazy_list(style: &dyn ListStyle, source: &dyn LazySource, env: &mut Environment) -> Node {
    let count = source.count();
    if count > 0 && source.extent().is_none() && source.extents().is_none() {
        panic!(
            "a List requires ForEach::item_extent/item_extents so the virtualized list keeps stable row geometry"
        );
    }
    let decorate = |mut node: Node, index: usize, item_count: usize| -> Node {
        node = style.make_row(
            node,
            &ListRowConfig {
                index,
                item_count,
                selected: false,
            },
        );
        node
    };
    let mut rows = build_lazy_stack_with(
        Component::LazyVStack,
        true,
        &StackConfig::default(),
        source,
        env,
        style.row_extent_overhead(),
        Some(&decorate),
    );
    rows.properties.insert(
        property_id::ROLE,
        (pathland_core::role::LIST as f32).to_bits(),
    );
    let rows = style.make_body(rows, count);
    finish_list(style, rows)
}

impl View for List {
    fn build_env(&self, env: &mut Environment) -> Node {
        let style = env.list_style();
        if let Some(source) = self.children.iter().find_map(|c| c.lazy_source()) {
            return build_lazy_list(style.as_ref(), source, env);
        }
        let count = self.children.len();
        let mut rows = Vec::with_capacity(count);
        for (index, child) in self.children.iter().enumerate() {
            let row = style.make_row(
                child.build_env(env),
                &ListRowConfig {
                    index,
                    item_count: count,
                    selected: false,
                },
            );
            rows.push(row);
        }
        let mut container = plain_node(Component::VStack, rows, BTreeMap::new());
        container.properties.insert(
            property_id::ROLE,
            (pathland_core::role::LIST as f32).to_bits(),
        );
        let rows = style.make_body(container, count);
        finish_list(style.as_ref(), rows)
    }
}

container_debug!(List);
children_static!(List);

fn build_lazy_grid(
    component: Component,
    vertical: bool,
    config: &GridConfig,
    source: &dyn LazySource,
    env: &mut Environment,
) -> Node {
    let tracks = match if vertical { config.columns } else { config.rows } {
        Some(Reactive::Static(value)) => (value as usize).max(1),
        _ => panic!("a windowed lazy grid requires a static columns/rows count"),
    };
    let count = source.count();
    let unit_count = if count == 0 {
        0
    } else {
        (count + tracks - 1) / tracks
    };
    let extent = source
        .extent()
        .unwrap_or_else(|| infer_lazy_extent(source, vertical, env));
    let (mut first, mut len) = source.window().get();
    if unit_count == 0 {
        first = 0;
        len = 0;
    } else {
        first = first.min(unit_count - 1);
        len = len.min(unit_count - first);
    }
    let mut node = plain_node(component, Vec::new(), BTreeMap::new());
    grid_apply(config, &mut node);
    node.properties.insert(property_id::ITEM_COUNT, unit_count as u32);
    node.properties.insert(property_id::ITEM_EXTENT, extent.to_bits());
    node.properties
        .insert(property_id::FIRST_ITEM_INDEX, first as u32);
    node.properties.insert(
        property_id::EVENT_LISTENERS,
        pathland_core::listener::VISIBLE_RANGE,
    );
    let mut keys = Vec::new();
    for unit in first..first + len {
        let start = unit * tracks;
        for offset in 0..tracks {
            let index = start + offset;
            if index >= count {
                break;
            }
            keys.push(source.key(index));
            node.children.push(source.build(index).build_env(env));
        }
    }
    node.lazy_keys = keys;
    node.lazy_ids = source.id_map();
    node
}

container_debug!(LazyVGrid);
/// A virtualized vertical grid.
#[derive(Default)]
pub struct LazyVGrid {
    config: GridConfig,
    children: Vec<Box<dyn View>>,
}

impl LazyVGrid {
    /// An empty lazy vertical grid.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Configurable for LazyVGrid {
    type Config = GridConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl Children for LazyVGrid {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for LazyVGrid {
    fn build_env(&self, _env: &mut Environment) -> Node {
        if let Some(source) = self.children.iter().find_map(|c| c.lazy_source()) {
            return build_lazy_grid(Component::LazyVGrid, true, &self.config, source, _env);
        }
        let mut node = plain_node(
            Component::LazyVGrid,
            build_children(&self.children, _env),
            BTreeMap::new(),
        );
        grid_apply(&self.config, &mut node);
        node
    }
}

view_statics!(LazyVGrid);
children_static!(LazyVGrid);

container_debug!(LazyHGrid);
/// A virtualized horizontal grid.
#[derive(Default)]
pub struct LazyHGrid {
    config: GridConfig,
    children: Vec<Box<dyn View>>,
}

impl LazyHGrid {
    /// An empty lazy horizontal grid.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Configurable for LazyHGrid {
    type Config = GridConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl Children for LazyHGrid {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for LazyHGrid {
    fn build_env(&self, _env: &mut Environment) -> Node {
        if let Some(source) = self.children.iter().find_map(|c| c.lazy_source()) {
            return build_lazy_grid(Component::LazyHGrid, false, &self.config, source, _env);
        }
        let mut node = plain_node(
            Component::LazyHGrid,
            build_children(&self.children, _env),
            BTreeMap::new(),
        );
        grid_apply(&self.config, &mut node);
        node
    }
}

view_statics!(LazyHGrid);
children_static!(LazyHGrid);

/// A lazy-stack data source (ADR-0014). Outside a lazy stack it renders every
/// row eagerly (a `VStack`); a `LazyVStack`/`LazyHStack` consumes it as a
/// windowed data source and builds only the rows in the shared window cell.
///
/// The host updates the window handle on `VISIBLE_RANGE`, then rebuilds and
/// emits the tree:
///
/// ```ignore
/// let foreach = ForEach::new(items, |item, i| Box::new(text(item)));
/// let window = foreach.window_handle();
/// let root = LazyVStack::children(vec![Box::new(foreach)]);
/// // on Event::VisibleRange { first_index, count, .. }:
/// window.set((first_index as usize, (count as usize) + 2));
/// let node = root.build();
/// engine.emit(&node, &mut guest)?;
/// ```
pub struct ForEach<T> {
    items: Vec<T>,
    content: Rc<dyn Fn(&T, usize) -> Box<dyn View>>,
    key: Option<fn(&T) -> u64>,
    extent: Option<f32>,
    extents: Option<Vec<f32>>,
    window: Rc<Cell<(usize, usize)>>,
    last_visible: Rc<Cell<Option<(usize, usize)>>>,
    ids: Rc<RefCell<BTreeMap<u64, (u32, u32)>>>,
}

/// A host-side handle that derives the lazy window from `VISIBLE_RANGE`
/// reports. It keeps a base margin plus a bounded, directional prefetch from
/// the observed report velocity, and grows a learned margin when a report shows
/// the visible range outran the previously emitted window
/// (spec/LAYOUT.md §Virtual extent, ADR-0015).
#[derive(Clone)]
pub struct VisibleWindow {
    window: Rc<Cell<(usize, usize)>>,
    last: Rc<Cell<Option<(usize, usize)>>>,
    learned: Cell<usize>,
    total: usize,
}

const MIN_BASE_OVERSCAN: usize = 6;
const MAX_PREFETCH_FLOOR: usize = 64;
const MAX_PREFETCH_VIEWPORTS: usize = 3;
const BASE_VIEWPORT_FRACTION: f32 = 0.5;
const LEARNED_STEP_FRACTION: f32 = 0.5;
const LATENCY_BUDGET_MS: f32 = 150.0;

fn ceil_usize(value: f32) -> usize {
    if !(value > 0.0) {
        return 0;
    }
    let floor = value as usize;
    if value > floor as f32 {
        floor + 1
    } else {
        floor
    }
}

fn base_margin(count: usize) -> usize {
    core::cmp::max(
        MIN_BASE_OVERSCAN,
        ceil_usize(count as f32 * BASE_VIEWPORT_FRACTION),
    )
}

fn margin_cap(count: usize) -> usize {
    core::cmp::max(MAX_PREFETCH_VIEWPORTS * count, MAX_PREFETCH_FLOOR)
}

fn learned_step(count: usize) -> usize {
    core::cmp::max(1, ceil_usize(count as f32 * LEARNED_STEP_FRACTION))
}

impl VisibleWindow {
    /// The current `(first absolute index, item count)` window.
    pub fn window(&self) -> (usize, usize) {
        self.window.get()
    }

    /// Update the window from a renderer's visible-range report. `elapsed_ms`
    /// is the time since the previous report; the host measures it.
    pub fn set_visible_range(&self, first: usize, count: usize, elapsed_ms: f32) {
        if self.total == 0 || count == 0 {
            self.last.set(None);
            self.window.set((0, 0));
            self.learned.set(0);
            return;
        }
        let previous = self.last.get();
        let delta = match previous {
            Some((p, _)) => first as isize - p as isize,
            None => 0,
        };
        self.last.set(Some((first, count)));
        let elapsed = if previous.is_none() {
            0.0
        } else {
            elapsed_ms.max(0.1)
        };

        // Feedback: if the report outran the window emitted last time, grow the
        // learned margin; otherwise relax it so idle lists stay compact.
        let cap = margin_cap(count);
        let (emitted_first, emitted_count) = self.window.get();
        let undershoot = if emitted_count == 0 {
            0
        } else {
            let emitted_last = emitted_first.saturating_add(emitted_count).saturating_sub(1);
            let visible_last = first.saturating_add(count).saturating_sub(1);
            core::cmp::max(
                emitted_first.saturating_sub(first),
                visible_last.saturating_sub(emitted_last),
            )
        };
        let learned = if undershoot > 0 {
            core::cmp::min(
                cap,
                self.learned
                    .get()
                    .saturating_add(core::cmp::min(undershoot, learned_step(count))),
            )
        } else {
            self.learned.get().saturating_sub(1)
        };
        self.learned.set(learned);

        let margin = core::cmp::min(base_margin(count).saturating_add(learned), cap);
        let velocity = if previous.is_none() || delta == 0 {
            0.0
        } else {
            delta.unsigned_abs() as f32 / elapsed
        };
        let velocity_extra = if previous.is_none() || delta == 0 {
            0
        } else {
            ceil_usize(velocity * LATENCY_BUDGET_MS)
        };
        // Cover the next report interval (the last delta) as well as the
        // estimated transport latency, bounded by the per-report cap.
        let travel_extra = if previous.is_none() || delta == 0 {
            0
        } else {
            core::cmp::min(delta.unsigned_abs().saturating_add(velocity_extra), cap)
        };
        let start = first
            .saturating_sub(margin)
            .saturating_sub(if delta < 0 { travel_extra } else { 0 });
        let end = first
            .saturating_add(count)
            .saturating_sub(1)
            .saturating_add(margin)
            .saturating_add(if delta > 0 { travel_extra } else { 0 })
            .min(self.total - 1);
        if end >= start {
            self.window.set((start, end - start + 1));
        } else {
            self.window.set((0, 0));
        }
    }
}

impl<T: 'static> ForEach<T> {
    /// A data source over `items` with a row builder.
    pub fn new(items: Vec<T>, content: impl Fn(&T, usize) -> Box<dyn View> + 'static) -> Self {
        Self {
            items,
            content: Rc::new(content),
            key: None,
            extent: None,
            extents: None,
            window: Rc::new(Cell::new((0, 30))),
            last_visible: Rc::new(Cell::new(None)),
            ids: Rc::new(RefCell::new(BTreeMap::new())),
        }
    }

    /// Declare a uniform main-axis item extent instead of inferring it from the
    /// row's fixed `.frame(height/width)`.
    pub fn item_extent(mut self, extent: f32) -> Self {
        self.extent = Some(extent);
        self.extents = None;
        self
    }

    /// Declare one main-axis extent per item (variable-height stacks). The
    /// engine emits `ITEM_EXTENTS` for the window plus the exact
    /// `FIRST_ITEM_OFFSET`/`TOTAL_EXTENT`; `ITEM_EXTENT` becomes the average.
    /// A numeric `.spacing(…)` is required for exact offsets.
    pub fn item_extents(mut self, extents: Vec<f32>) -> Self {
        self.extents = Some(extents);
        self.extent = None;
        self
    }

    /// A stable item key used by the engine's keyed window reconcile.
    pub fn key(mut self, key: fn(&T) -> u64) -> Self {
        self.key = Some(key);
        self
    }

    /// The shared `(first absolute index, item count)` window cell.
    pub fn window_handle(&self) -> Rc<Cell<(usize, usize)>> {
        self.window.clone()
    }

    /// A host-side handle that applies the engine's reactive prefetch policy on
    /// `VISIBLE_RANGE` reports.
    pub fn visible_handle(&self) -> VisibleWindow {
        VisibleWindow {
            window: self.window.clone(),
            last: self.last_visible.clone(),
            learned: Cell::new(0),
            total: self.items.len(),
        }
    }
}

impl<T: 'static> View for ForEach<T> {
    fn build_env(&self, env: &mut Environment) -> Node {
        let mut node = Node::from_component(&Component::VStack);
        for index in 0..self.items.len() {
            node.children.push((self.content)(&self.items[index], index).build_env(env));
        }
        node
    }

    fn lazy_source(&self) -> Option<&dyn LazySource> {
        Some(self)
    }
}

impl<T: 'static> LazySource for ForEach<T> {
    fn count(&self) -> usize {
        self.items.len()
    }
    fn extent(&self) -> Option<f32> {
        self.extent
    }
    fn extents(&self) -> Option<&[f32]> {
        self.extents.as_deref()
    }
    fn id_map(&self) -> Option<Rc<RefCell<BTreeMap<u64, (u32, u32)>>>> {
        Some(self.ids.clone())
    }
    fn build(&self, index: usize) -> Box<dyn View> {
        (self.content)(&self.items[index], index)
    }
    fn key(&self, index: usize) -> u64 {
        match self.key {
            Some(key) => key(&self.items[index]),
            None => index as u64,
        }
    }
    fn window(&self) -> Rc<Cell<(usize, usize)>> {
        self.window.clone()
    }
}

fn infer_lazy_extent(source: &dyn LazySource, vertical: bool, env: &mut Environment) -> f32 {
    let probe = source.build(0).build_env(env);
    let property = if vertical {
        property_id::HEIGHT
    } else {
        property_id::WIDTH
    };
    if let Some(bits) = probe.properties.get(&property) {
        let value = f32::from_bits(*bits);
        if value.is_finite() && value > 0.0 {
            return value;
        }
    }
    panic!(
        "a windowed lazy stack requires each ForEach row to declare a fixed main-axis frame          (e.g. .frame(height: 44.0)) or ForEach::item_extent"
    );
}

fn build_lazy_stack(
    component: Component,
    vertical: bool,
    config: &StackConfig,
    source: &dyn LazySource,
    env: &mut Environment,
) -> Node {
    build_lazy_stack_with(component, vertical, config, source, env, 0.0, None)
}

/// Build a windowed lazy stack with an optional row decorator and extra
/// per-row extent (the `List` style chrome).
fn build_lazy_stack_with(
    component: Component,
    vertical: bool,
    config: &StackConfig,
    source: &dyn LazySource,
    env: &mut Environment,
    row_overhead: f32,
    decorate: Option<&dyn Fn(Node, usize, usize) -> Node>,
) -> Node {
    let count = source.count();
    let extents = source.extents();
    if let Some(values) = extents {
        assert_eq!(
            values.len(),
            count,
            "ForEach::item_extents length must match the item count"
        );
    }
    let extent = match extents {
        Some(values) if !values.is_empty() => {
            values.iter().sum::<f32>() / values.len() as f32 + row_overhead
        }
        _ => source
            .extent()
            .unwrap_or_else(|| infer_lazy_extent(source, vertical, env))
            + row_overhead,
    };
    let (mut first, mut len) = source.window().get();
    if count == 0 {
        first = 0;
        len = 0;
    } else {
        first = first.min(count - 1);
        len = len.min(count - first);
    }
    let mut properties = BTreeMap::new();
    if let Some(a) = config.alignment {
        properties.insert(property_id::ALIGNMENT, (a.value() as f32).to_bits());
    }
    properties.insert(property_id::ITEM_COUNT, count as u32);
    properties.insert(property_id::ITEM_EXTENT, extent.to_bits());
    properties.insert(property_id::FIRST_ITEM_INDEX, first as u32);
    properties.insert(
        property_id::EVENT_LISTENERS,
        pathland_core::listener::VISIBLE_RANGE,
    );
    let mut node = plain_node(component, Vec::new(), properties);
    if let Some(s) = &config.spacing {
        apply_length(&mut node, property_id::SPACING, s);
    }
    let spacing = node
        .properties
        .get(&property_id::SPACING)
        .copied()
        .map(f32::from_bits)
        .unwrap_or(0.0)
        .max(0.0);
    let mut list_extents: Option<Vec<f32>> = None;
    if let Some(values) = extents {
        if count > 0 {
            let first_offset = values[..first].iter().sum::<f32>()
                + row_overhead * first as f32
                + spacing * first as f32;
            let total_extent = values.iter().sum::<f32>()
                + row_overhead * count as f32
                + spacing * (count.saturating_sub(1)) as f32;
            node.properties
                .insert(property_id::FIRST_ITEM_OFFSET, first_offset.to_bits());
            node.properties
                .insert(property_id::TOTAL_EXTENT, total_extent.to_bits());
            list_extents = Some(
                values[first..first + len]
                    .iter()
                    .map(|value| value + row_overhead)
                    .collect(),
            );
        }
    }
    if let Some(values) = &list_extents {
        node.list_properties
            .insert(property_id::ITEM_EXTENTS, values.clone());
    }
    let main_property = if vertical {
        property_id::HEIGHT
    } else {
        property_id::WIDTH
    };
    let mut keys = Vec::with_capacity(len);
    for index in first..first + len {
        let mut child = source.build(index).build_env(env);
        if let Some(decorate) = decorate {
            child = decorate(child, index, count);
        }
        if let Some(values) = extents {
            child
                .properties
                .insert(main_property, (values[index] + row_overhead).to_bits());
            child.property_bindings.remove(&main_property);
        } else if row_overhead > 0.0 {
            child
                .properties
                .insert(main_property, extent.to_bits());
            child.property_bindings.remove(&main_property);
        }
        keys.push(source.key(index));
        node.children.push(child);
    }
    node.lazy_keys = keys;
    node.lazy_ids = source.id_map();
    node
}

container_debug!(LazyVStack);
/// A virtualized vertical stack.
#[derive(Default)]
pub struct LazyVStack {
    config: StackConfig,
    children: Vec<Box<dyn View>>,
}

impl LazyVStack {
    /// An empty lazy vertical stack.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Configurable for LazyVStack {
    type Config = StackConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl Children for LazyVStack {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for LazyVStack {
    fn build_env(&self, env: &mut Environment) -> Node {
        if let Some(source) = self.children.iter().find_map(|c| c.lazy_source()) {
            return build_lazy_stack(Component::LazyVStack, true, &self.config, source, env);
        }
        let mut p = BTreeMap::new();
        if let Some(a) = self.config.alignment {
            p.insert(property_id::ALIGNMENT, (a.value() as f32).to_bits());
        }
        let mut node = plain_node(Component::LazyVStack, build_children(&self.children, env), p);
        if let Some(s) = self.config.spacing {
            apply_length(&mut node, property_id::SPACING, &s);
        }
        node
    }
}

view_statics!(LazyVStack);
children_static!(LazyVStack);

container_debug!(LazyHStack);
/// A virtualized horizontal stack.
#[derive(Default)]
pub struct LazyHStack {
    config: StackConfig,
    children: Vec<Box<dyn View>>,
}

impl LazyHStack {
    /// An empty lazy horizontal stack.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Configurable for LazyHStack {
    type Config = StackConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl Children for LazyHStack {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for LazyHStack {
    fn build_env(&self, env: &mut Environment) -> Node {
        if let Some(source) = self.children.iter().find_map(|c| c.lazy_source()) {
            return build_lazy_stack(Component::LazyHStack, false, &self.config, source, env);
        }
        let mut p = BTreeMap::new();
        if let Some(a) = self.config.alignment {
            p.insert(property_id::ALIGNMENT, (a.value() as f32).to_bits());
        }
        let mut node = plain_node(Component::LazyHStack, build_children(&self.children, env), p);
        if let Some(s) = self.config.spacing {
            apply_length(&mut node, property_id::SPACING, &s);
        }
        node
    }
}

view_statics!(LazyHStack);
children_static!(LazyHStack);

// ---------------------------------------------------------------------------
// Semantic controls
// ---------------------------------------------------------------------------

/// An interactive button.
#[derive(Default)]
pub struct Button {
    config: ButtonConfig,
}

/// [`Button`] values.
#[derive(Default)]
pub struct ButtonConfig {
    /// The button label.
    pub label: String,
    /// The action fired on tap.
    pub action: Option<Rc<RefCell<dyn FnMut() + 'static>>>,
}

impl ButtonConfig {
    /// Set the button label.
    pub fn label(&mut self, label: impl Into<String>) -> &mut Self {
        self.label = label.into();
        self
    }

    /// Set the action fired on tap.
    pub fn action(&mut self, action: impl FnMut() + 'static) -> &mut Self {
        self.action = Some(Rc::new(RefCell::new(action)));
        self
    }
}

impl Button {
    /// A button with the given label.
    pub fn new(label: &str) -> Self {
        let mut config = ButtonConfig::default();
        config.label(label);
        Self { config }
    }
}

impl Configurable for Button {
    type Config = ButtonConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl View for Button {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(
            Component::Button {
                label: self.config.label.clone(),
            },
            Vec::new(),
            BTreeMap::new(),
        );
        // A button action is a tap gesture on the button node (whole button
        // tappable); the renderer reports the raw pointer events.
        if let Some(action) = &self.config.action {
            let existing = node
                .properties
                .get(&property_id::EVENT_LISTENERS)
                .copied()
                .unwrap_or(0);
            node.properties.insert(
                property_id::EVENT_LISTENERS,
                existing | pathland_core::listener::POINTER_DOWN | pathland_core::listener::POINTER_UP,
            );
            node.gestures.push(Gesture::Tap(action.clone()));
        }
        // The active style supplies the button's content (Composite Override
        // Mode); the default style keeps the native path (no content child).
        let style = _env.button_style();
        if let Some(content) = style.make_body(&self.config) {
            node.children.push(content.build_env(_env));
        }
        node
    }
}

view_statics!(Button);

/// A button view (shorthand for [`Button::new`]).
pub fn button(label: &str) -> Button {
    Button::new(label)
}

/// A single-line text input.
#[derive(Debug, Clone, Default)]
pub struct TextField {
    config: TextFieldConfig,
}

/// [`TextField`] values.
#[derive(Debug, Clone, Default)]
pub struct TextFieldConfig {
    /// The placeholder (emits `PROMPT`).
    pub placeholder: String,
    /// A two-way text binding (writes back on `TEXT_CHANGED`).
    pub binding: Option<WritableSignal<String>>,
}

impl TextFieldConfig {
    /// Set the placeholder.
    pub fn placeholder(&mut self, placeholder: impl Into<String>) -> &mut Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Bind the field's value to a signal (two-way).
    pub fn text(&mut self, signal: WritableSignal<String>) -> &mut Self {
        self.binding = Some(signal);
        self
    }
}

impl TextField {
    /// A text field with the given placeholder.
    pub fn new(placeholder: &str) -> Self {
        let mut config = TextFieldConfig::default();
        config.placeholder(placeholder);
        Self { config }
    }
}

impl Configurable for TextField {
    type Config = TextFieldConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl View for TextField {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(Component::TextField, Vec::new(), BTreeMap::new());
        if !self.config.placeholder.is_empty() {
            node.string_properties
                .insert(property_id::PROMPT, self.config.placeholder.clone());
        }
        if let Some(signal) = &self.config.binding {
            bind_text(&mut node, signal.clone());
        }
        node
    }
}

view_statics!(TextField);

/// A multi-line text input.
#[derive(Debug, Clone, Default)]
pub struct TextEditor {
    config: TextEditorConfig,
}

/// [`TextEditor`] values.
#[derive(Debug, Clone, Default)]
pub struct TextEditorConfig {
    /// A two-way text binding (writes back on `TEXT_CHANGED`).
    pub binding: Option<WritableSignal<String>>,
}

impl TextEditorConfig {
    /// Bind the editor's value to a signal (two-way).
    pub fn text(&mut self, signal: WritableSignal<String>) -> &mut Self {
        self.binding = Some(signal);
        self
    }
}

impl Configurable for TextEditor {
    type Config = TextEditorConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl View for TextEditor {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(Component::TextEditor, Vec::new(), BTreeMap::new());
        if let Some(signal) = &self.config.binding {
            bind_text(&mut node, signal.clone());
        }
        node
    }
}

view_statics!(TextEditor);

/// A boolean control with a `TOGGLE_STYLE` token (0=Switch, 1=Checkbox, 2=Button).
#[derive(Debug, Clone, Default)]
pub struct Toggle {
    config: ToggleConfig,
}

/// [`Toggle`] values.
#[derive(Debug, Clone, Default)]
pub struct ToggleConfig {
    /// The `TOGGLE_STYLE` token (0=Switch, 1=Checkbox, 2=Button).
    pub style: u8,
    /// A two-way boolean binding (writes back on `VALUE_CHANGED`).
    pub binding: Option<WritableSignal<bool>>,
}

impl ToggleConfig {
    /// Set the toggle style token.
    pub fn style(&mut self, style: u8) -> &mut Self {
        self.style = style;
        self
    }
    /// Bind the checked state to a signal (two-way).
    pub fn is_on(&mut self, signal: WritableSignal<bool>) -> &mut Self {
        self.binding = Some(signal);
        self
    }
}

impl View for Toggle {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut p = BTreeMap::new();
        p.insert(
            property_id::TOGGLE_STYLE,
            (self.config.style as f32).to_bits(),
        );
        let mut node = plain_node(Component::Toggle, Vec::new(), p);
        if let Some(signal) = &self.config.binding {
            bind_value_bool(&mut node, property_id::SELECTED, signal.clone());
        }
        node
    }
}

impl Configurable for Toggle {
    type Config = ToggleConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

view_statics!(Toggle);

/// A numeric range control.
#[derive(Debug, Clone, Default)]
pub struct Slider {
    config: RangeConfig,
}

/// A numeric range (`Slider`/`Stepper`): value + min + max (+ optional binding).
#[derive(Debug, Clone, Default)]
pub struct RangeConfig {
    /// The current value.
    pub value: f32,
    /// The range minimum.
    pub min: f32,
    /// The range maximum.
    pub max: f32,
    /// A two-way value binding (writes back on `VALUE_CHANGED`).
    pub binding: Option<WritableSignal<f32>>,
}

impl RangeConfig {
    pub fn value(&mut self, value: f32) -> &mut Self {
        self.value = value;
        self
    }
    pub fn min(&mut self, min: f32) -> &mut Self {
        self.min = min;
        self
    }
    pub fn max(&mut self, max: f32) -> &mut Self {
        self.max = max;
        self
    }
    /// Bind the value to a signal (two-way); its current value is the initial.
    pub fn bind(&mut self, signal: WritableSignal<f32>) -> &mut Self {
        self.value = signal.get().unwrap_or(0.0);
        self.binding = Some(signal);
        self
    }
}

fn range_props(config: &RangeConfig) -> BTreeMap<u16, u32> {
    let mut p = BTreeMap::new();
    p.insert(property_id::VALUE, config.value.to_bits());
    p.insert(property_id::MIN_VALUE, config.min.to_bits());
    p.insert(property_id::MAX_VALUE, config.max.to_bits());
    p
}

fn build_range(component: Component, config: &RangeConfig) -> Node {
    let mut node = plain_node(component, Vec::new(), range_props(config));
    if let Some(signal) = &config.binding {
        bind_value_f32(&mut node, property_id::VALUE, signal.clone());
    }
    node
}

impl View for Slider {
    fn build_env(&self, _env: &mut Environment) -> Node {
        build_range(Component::Slider, &self.config)
    }
}

impl Configurable for Slider {
    type Config = RangeConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

view_statics!(Slider);

/// An increment/decrement control.
#[derive(Debug, Clone, Default)]
pub struct Stepper {
    config: RangeConfig,
}

impl View for Stepper {
    fn build_env(&self, _env: &mut Environment) -> Node {
        build_range(Component::Stepper, &self.config)
    }
}

impl Configurable for Stepper {
    type Config = RangeConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

view_statics!(Stepper);

/// A date & time picker.
#[derive(Debug, Clone, Default)]
pub struct DatePicker {
    config: DatePickerConfig,
}

/// [`DatePicker`] values.
#[derive(Debug, Clone, Default)]
pub struct DatePickerConfig {
    /// The `DATE_PICKER_MODE` token (date/time/dateAndTime).
    pub mode: u8,
}

impl DatePickerConfig {
    /// Set the `DATE_PICKER_MODE` token.
    pub fn mode(&mut self, mode: u8) -> &mut Self {
        self.mode = mode;
        self
    }
}

impl Configurable for DatePicker {
    type Config = DatePickerConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

impl View for DatePicker {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(Component::DatePicker, Vec::new(), BTreeMap::new());
        if self.config.mode != 0 {
            node.properties.insert(
                property_id::DATE_PICKER_MODE,
                (self.config.mode as f32).to_bits(),
            );
        }
        node
    }
}

view_statics!(DatePicker);

container_debug!(Picker);
/// A selection control (options are children).
#[derive(Default)]
pub struct Picker {
    children: Vec<Box<dyn View>>,
    binding: Option<WritableSignal<f32>>,
}

impl Picker {
    /// An empty picker.
    pub fn new() -> Self {
        Self::default()
    }
    /// Bind the selected index (as `f32`) to a signal (two-way).
    pub fn bind(mut self, signal: WritableSignal<f32>) -> Self {
        self.binding = Some(signal);
        self
    }
}

impl Children for Picker {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for Picker {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut node = plain_node(
            Component::Picker,
            build_children(&self.children, _env),
            BTreeMap::new(),
        );
        if let Some(signal) = &self.binding {
            bind_value_f32(&mut node, property_id::VALUE, signal.clone());
        }
        node
    }
}

children_static!(Picker);

container_debug!(Menu);
/// A contextual action trigger + popover (action items are children).
#[derive(Default)]
pub struct Menu {
    children: Vec<Box<dyn View>>,
}

impl Menu {
    /// An empty menu.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Children for Menu {
    fn set_children(&mut self, children: Vec<Box<dyn View>>) {
        self.children = children;
    }
}

impl View for Menu {
    fn build_env(&self, _env: &mut Environment) -> Node {
        plain_node(
            Component::Menu,
            build_children(&self.children, _env),
            BTreeMap::new(),
        )
    }
}

children_static!(Menu);

/// A native color picker.
#[derive(Debug, Clone, Default)]
pub struct ColorPicker {
    config: ColorPickerConfig,
}

/// [`ColorPicker`] values.
#[derive(Debug, Clone, Default)]
pub struct ColorPickerConfig {
    /// The packed `0xAARRGGBB` value.
    pub value: u32,
}

impl ColorPickerConfig {
    /// Set the packed color value.
    pub fn value(&mut self, value: u32) -> &mut Self {
        self.value = value;
        self
    }
}

impl View for ColorPicker {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut p = BTreeMap::new();
        p.insert(property_id::COLOR_VALUE, self.config.value);
        plain_node(Component::ColorPicker, Vec::new(), p)
    }
}

impl Configurable for ColorPicker {
    type Config = ColorPickerConfig;
    fn config(&self) -> &Self::Config {
        &self.config
    }
    fn config_mut(&mut self) -> &mut Self::Config {
        &mut self.config
    }
}

view_statics!(ColorPicker);

// ---------------------------------------------------------------------------
// Structural reactivity + navigation
// ---------------------------------------------------------------------------

/// A **structural container**: builds `then` or `else` from a boolean selector
/// signal. Structural reactivity is the Rust DSL's rebuild model — the host
/// re-builds the tree and re-emits, and the engine reconciles the change into
/// `TREE` deltas (identical structure emits zero opcodes).
pub struct Conditional {
    selector: Signal<bool>,
    then_branch: Box<dyn View>,
    else_branch: Box<dyn View>,
}

impl Conditional {
    /// `if selector { then } else { else }`.
    pub fn when(
        selector: Signal<bool>,
        then_branch: impl View + 'static,
        else_branch: impl View + 'static,
    ) -> Self {
        Self {
            selector,
            then_branch: Box::new(then_branch),
            else_branch: Box::new(else_branch),
        }
    }
}

impl View for Conditional {
    fn build_env(&self, env: &mut Environment) -> Node {
        if self.selector.get().unwrap_or(false) {
            self.then_branch.build_env(env)
        } else {
            self.else_branch.build_env(env)
        }
    }
}

/// Path parameters captured from a route pattern (`/users/:id`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Params {
    values: BTreeMap<String, String>,
}

impl Params {
    /// A parameter by name.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// An `i64` parameter.
    pub fn int_value(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(|s| s.parse().ok())
    }
}

/// A destination factory.
type RouteFactory = Rc<dyn Fn(&Params) -> Box<dyn View>>;

/// Maps path patterns to destination factories.
#[derive(Default)]
pub struct RouteTable {
    routes: Vec<(String, RouteFactory)>,
    fallback: Option<RouteFactory>,
}

impl RouteTable {
    /// An empty route table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a route (`/users/:id`).
    pub fn route(
        mut self,
        pattern: &str,
        factory: impl Fn(&Params) -> Box<dyn View> + 'static,
    ) -> Self {
        self.routes.push((String::from(pattern), Rc::new(factory)));
        self
    }

    /// Set the fallback (404) destination.
    pub fn fallback(mut self, factory: impl Fn(&Params) -> Box<dyn View> + 'static) -> Self {
        self.fallback = Some(Rc::new(factory));
        self
    }

    /// Build the destination for `path` (the fallback if nothing matches).
    pub fn build(&self, path: &str) -> Box<dyn View> {
        for (pattern, factory) in &self.routes {
            if let Some(params) = match_path(pattern, path) {
                return factory(&params);
            }
        }
        if let Some(fallback) = &self.fallback {
            return fallback(&Params::default());
        }
        Box::new(Spacer)
    }
}

/// Match a `path` against a `/a/:b` pattern, capturing params.
fn match_path(pattern: &str, path: &str) -> Option<Params> {
    let pat: Vec<&str> = pattern.trim_matches('/').split('/').collect();
    let got: Vec<&str> = path.trim_matches('/').split('/').collect();
    if pat.len() != got.len() {
        return None;
    }
    let mut params = Params::default();
    for (p, g) in pat.iter().zip(got.iter()) {
        if let Some(name) = p.strip_prefix(':') {
            params.values.insert(String::from(name), String::from(*g));
        } else if p != g {
            return None;
        }
    }
    Some(params)
}

/// The navigation operation a link performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavOp {
    /// Direct selection (no back-stack entry).
    Navigate,
    /// Drill-down (push the current path).
    Push,
    /// Replace the current path (no back-stack change).
    Replace,
}

/// App-owned navigation state: the current-path signal plus a back-stack.
pub struct Router {
    path: WritableSignal<String>,
    back: Rc<RefCell<Vec<String>>>,
}

impl Router {
    /// A router over a current-path signal.
    pub fn new(path: WritableSignal<String>) -> Self {
        Self {
            path,
            back: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// The current path.
    pub fn path(&self) -> String {
        self.path.get().unwrap_or_default()
    }

    /// The back-stack depth.
    pub fn depth(&self) -> u32 {
        self.back.borrow().len() as u32
    }

    /// Select `to` (no back-stack entry).
    pub fn navigate(&self, to: impl Into<String>) {
        self.path.set(to.into());
    }

    /// Drill down to `to`, pushing the current path.
    pub fn push(&self, to: impl Into<String>) {
        self.back.borrow_mut().push(self.path());
        self.path.set(to.into());
    }

    /// Replace the current path (no back-stack change).
    pub fn replace(&self, to: impl Into<String>) {
        self.path.set(to.into());
    }

    /// Go back one step (pop the back-stack).
    pub fn pop(&self) {
        if let Some(previous) = self.back.borrow_mut().pop() {
            self.path.set(previous);
        }
    }

    /// The current-path signal (for host URL sync).
    pub fn signal(&self) -> WritableSignal<String> {
        self.path.clone()
    }
}

/// A navigation slot: builds the current destination and carries `ROUTE` /
/// `NAV_DEPTH` / `NAV_CHROME` on its container node. A slot carrying `ROUTE`
/// is the structural trigger a renderer may promote onto native navigation.
pub struct NavigationContainer {
    router: Rc<Router>,
    table: RouteTable,
    chrome: u8,
}

impl NavigationContainer {
    /// A navigation slot over `router` with `table`.
    pub fn new(router: Rc<Router>, table: RouteTable) -> Self {
        Self {
            router,
            table,
            chrome: 0,
        }
    }

    /// Set the `NAV_CHROME` mode token (0 = platform default, 1 = custom).
    pub fn chrome(mut self, chrome: u8) -> Self {
        self.chrome = chrome;
        self
    }
}

impl View for NavigationContainer {
    fn build_env(&self, env: &mut Environment) -> Node {
        let path = self.router.path();
        let destination = self.table.build(&path).build_env(env);
        let mut node = plain_node(Component::VStack, vec![destination], BTreeMap::new());
        node.string_properties.insert(property_id::ROUTE, path);
        node.properties
            .insert(property_id::NAV_DEPTH, self.router.depth());
        node.properties
            .insert(property_id::NAV_CHROME, (self.chrome as f32).to_bits());
        node
    }
}

/// A button that changes the route through a router.
pub struct NavigationLink {
    label: String,
    router: Rc<Router>,
    to: String,
    op: NavOp,
}

impl NavigationLink {
    /// A push link (`label` → `to`).
    pub fn of(label: &str, router: Rc<Router>, to: &str) -> Self {
        Self {
            label: String::from(label),
            router,
            to: String::from(to),
            op: NavOp::Push,
        }
    }

    /// A link with an explicit operation.
    pub fn with_op(label: &str, router: Rc<Router>, to: &str, op: NavOp) -> Self {
        Self {
            label: String::from(label),
            router,
            to: String::from(to),
            op,
        }
    }
}

impl View for NavigationLink {
    fn build_env(&self, env: &mut Environment) -> Node {
        let router = self.router.clone();
        let to = self.to.clone();
        let op = self.op;
        Button::with(|b| {
            b.label(self.label.clone());
            b.action(move || match op {
                NavOp::Navigate => router.navigate(to.clone()),
                NavOp::Push => router.push(to.clone()),
                NavOp::Replace => router.replace(to.clone()),
            });
        })
        .build_env(env)
    }
}

// ---------------------------------------------------------------------------
// Core component macros + free functions
// ---------------------------------------------------------------------------

/// Build a vertical stack from a comma-separated list of views.
///
/// Each child is boxed automatically, so children can mix `Text`, `HStack`,
/// modified views, or custom `View` implementations.
///
/// ```
/// use pathland_view::{vstack, text, View};
/// let node = vstack![text("a"), text("b")].build();
/// # let _ = node;
/// ```
#[macro_export]
macro_rules! vstack {
    ($($child:expr),* $(,)?) => {{
        #[allow(unused_imports)]
        use $crate::Children as _;
        $crate::VStack::new().children($crate::vec![$($crate::Box::new($child)),*])
    }};
}

/// Build a horizontal stack from a comma-separated list of views.
///
/// See [`vstack!`] for details.
#[macro_export]
macro_rules! hstack {
    ($($child:expr),* $(,)?) => {{
        #[allow(unused_imports)]
        use $crate::Children as _;
        $crate::HStack::new().children($crate::vec![$($crate::Box::new($child)),*])
    }};
}

/// A text view from a string literal (shorthand for [`Text::new`]).
pub fn text(content: &str) -> Text {
    Text::new(content)
}

/// Build a literal text leaf (no Markdown parsing).
pub fn plain_text(content: &str) -> Text {
    Text::plain(content)
}

/// Build a text leaf from attributed content.
pub fn attributed_text(value: impl Into<pathland_core::AttributedString>) -> Text {
    Text::attributed(value)
}

/// Build a text leaf parsed from inline Markdown.
pub fn markdown_text(input: &str) -> Text {
    Text::markdown(input)
}

// ---------------------------------------------------------------------------
// ViewThatFits (fit slot)
// ---------------------------------------------------------------------------

/// A `ViewThatFits` candidate: a view plus the minimum container width at which
/// it is selected. The candidates' thresholds form the wire `FIT_QUERY` table
/// (ascending); the renderer measures its allocated width, derives the fit
/// locally, and reports `FIT_CHANGED` (spec/PRIMITIVES.md §ViewThatFits).
pub struct Fit {
    view: Box<dyn View>,
    min_width: f32,
}

impl Fit {
    /// A candidate shown when the slot's width is at least `min_width`.
    pub fn new(view: impl View + 'static, min_width: f32) -> Self {
        Self {
            view: Box::new(view),
            min_width,
        }
    }

    /// A candidate with threshold 0 — always applicable (the fallback).
    pub fn any(view: impl View + 'static) -> Self {
        Self {
            view: Box::new(view),
            min_width: 0.0,
        }
    }
}

/// The fit slot (`VIEW_THAT_FITS`): shows **one** candidate — the selected one
/// — so only the selected child is ever transmitted. Candidates are held DSL-side;
/// the emitted `FIT_QUERY` (ascending thresholds) lets the renderer pick.
///
/// The Rust DSL currently holds a **fixed** selected index (reactive selection
/// via `FIT_CHANGED` is the Java DSL's structural slot; the retained
/// `Component::ViewThatFits` output is identical).
#[derive(Default)]
pub struct ViewThatFits {
    fits: Vec<Fit>,
    fit_index: usize,
}

impl core::fmt::Debug for ViewThatFits {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ViewThatFits")
            .field("fits", &self.fits.len())
            .field("fit_index", &self.fit_index)
            .finish()
    }
}

impl ViewThatFits {
    /// A slot over the given candidates (author order = fit preference; the
    /// emitted `FIT_QUERY` is their ascending `minWidth`s, stable).
    pub fn new(fits: Vec<Fit>) -> Self {
        Self { fits, fit_index: 0 }
    }

    /// Select a candidate by its ascending `FIT_QUERY` index (default 0 — the
    /// smallest threshold / fallback).
    pub fn with_fit(mut self, index: usize) -> Self {
        self.fit_index = index;
        self
    }
}

impl View for ViewThatFits {
    fn build_env(&self, _env: &mut Environment) -> Node {
        let mut sorted: Vec<&Fit> = self.fits.iter().collect();
        sorted.sort_by(|a, b| {
            a.min_width
                .partial_cmp(&b.min_width)
                .unwrap_or(core::cmp::Ordering::Equal)
        });
        let thresholds: Vec<f32> = sorted.iter().map(|f| f.min_width).collect();
        let index = self.fit_index.min(sorted.len().saturating_sub(1));
        let mut node = plain_node(Component::ViewThatFits, Vec::new(), BTreeMap::new());
        node.list_properties
            .insert(property_id::FIT_QUERY, thresholds);
        if let Some(fit) = sorted.get(index) {
            node.children.push(fit.view.build_env(_env));
        }
        node
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_builds_plain_node() {
        let node = Text::new("ab").build();
        assert_eq!(node.id, 0);
        assert_eq!(node.component, Component::Text { text: "ab".into() });
        assert!(node.properties.is_empty());
        assert!(node.children.is_empty());
    }

    #[test]
    fn text_with_configures_content() {
        let node = Text::with(|t| {
            t.text("hi");
        })
        .build();
        assert_eq!(node.component, Component::Text { text: "hi".into() });
    }

    #[test]
    fn text_parses_markdown_by_default_and_plain_opts_out() {
        assert!(Text::new("**hi**").build().markdown_text);
        assert!(!Text::plain("**hi**").build().markdown_text);
    }

    #[test]
    fn markdown_text_builds_attributed_text() {
        let node = Text::markdown("**hi**").build();
        assert_eq!(node.component, Component::Text { text: "hi".into() });
        assert!(node.attributed_text.is_some());
        assert_eq!(node.attributed_text.unwrap().text(), "hi");
    }

    #[test]
    fn modifiers_chain_and_apply_to_node() {
        let node = Text::new("hi")
            .modifiers((
                Padding(16.0),
                ForegroundStyle(Color::argb(0xFF_0000FF)),
                Background(Color::argb(0xFF_EEEEEE)),
            ))
            .build();
        assert_eq!(
            node.properties.get(&property_id::PADDING),
            Some(&16.0f32.to_bits())
        );
        assert_eq!(node.properties.get(&property_id::COLOR), Some(&0xFF_0000FF));
        assert_eq!(
            node.properties.get(&property_id::BACKGROUND_COLOR),
            Some(&0xFF_EEEEEE)
        );
    }

    #[test]
    fn single_modifier_needs_no_tuple() {
        let node = Text::new("x").modifiers(Padding(8.0)).build();
        assert_eq!(
            node.properties.get(&property_id::PADDING),
            Some(&8.0f32.to_bits())
        );
    }

    #[test]
    fn modules_apply_in_any_order() {
        // values, then modifiers, then children — and the reverse — are equal.
        let a = VStack::with(|v| {
            v.spacing(4.0);
        })
        .modifiers(Padding(8.0))
        .children(vec![Box::new(text("a"))])
        .build();
        let b = VStack::children(vec![Box::new(text("a"))])
            .with(|v| {
                v.spacing(4.0);
            })
            .modifiers(Padding(8.0))
            .build();
        assert_eq!(a, b);
    }

    #[test]
    fn color_token_refs_ride_design_token_properties() {
        let node = Text::new("hi")
            .modifiers((
                ForegroundStyle(Color::token("color.primary")),
                Background(Color::token("dark.color.surface")),
                Border::new(Color::token("color.border"), 1.0),
            ))
            .build();
        assert!(
            !node.properties.contains_key(&property_id::COLOR),
            "no literal"
        );
        assert_eq!(
            node.token_properties
                .get(&property_id::COLOR)
                .map(String::as_str),
            Some("color.primary")
        );
        assert_eq!(
            node.token_properties
                .get(&property_id::BACKGROUND_COLOR)
                .map(String::as_str),
            Some("dark.color.surface")
        );
        assert_eq!(
            node.token_properties
                .get(&property_id::BORDER_COLOR)
                .map(String::as_str),
            Some("color.border")
        );
        assert_eq!(
            node.properties.get(&property_id::BORDER_WIDTH),
            Some(&1.0f32.to_bits())
        );
    }

    #[test]
    fn length_and_font_family_tokens_ride_token_properties() {
        let node = Text::new("x")
            .modifiers((
                Padding(Length::token("space.2")),
                FontSize(Length::token("font.body.size")),
                Border::new(Color::token("color.border"), Length::token("border.width.thin")),
                CornerRadius(Length::token("radius.lg")),
                FontFamily::token("font.body.family"),
            ))
            .build();
        assert_eq!(
            node.token_properties.get(&property_id::PADDING).map(String::as_str),
            Some("space.2")
        );
        assert_eq!(
            node.token_properties.get(&property_id::FONT_SIZE).map(String::as_str),
            Some("font.body.size")
        );
        assert_eq!(
            node.token_properties.get(&property_id::BORDER_WIDTH).map(String::as_str),
            Some("border.width.thin")
        );
        assert_eq!(
            node.token_properties.get(&property_id::BORDER_RADIUS).map(String::as_str),
            Some("radius.lg")
        );
        assert_eq!(
            node.token_properties.get(&property_id::FONT_FAMILY).map(String::as_str),
            Some("font.body.family")
        );
        // A literal still emits the numeric property (no token ref).
        let literal = Text::new("y").modifiers(Padding(8.0)).build();
        assert_eq!(
            literal.properties.get(&property_id::PADDING).copied(),
            Some(8.0f32.to_bits())
        );
    }

    #[test]
    fn color_view_with_token_builds_token_property() {
        let node = Color::token("color.primary").build();
        assert_eq!(node.component, Component::Color);
        assert_eq!(
            node.token_properties
                .get(&property_id::COLOR)
                .map(String::as_str),
            Some("color.primary")
        );
    }

    #[test]
    fn vstack_children_build_to_node_children() {
        let node = vstack![text("a"), text("b")]
            .with(|v| {
                v.spacing(4.0);
            })
            .modifiers(Padding(8.0))
            .build();
        assert_eq!(node.component, Component::VStack);
        assert_eq!(node.children.len(), 2);
        assert_eq!(
            node.properties.get(&property_id::SPACING),
            Some(&4.0f32.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::PADDING),
            Some(&8.0f32.to_bits())
        );
    }

    #[test]
    fn nested_stacks_build_via_macros() {
        let node = vstack![text("a"), hstack![text("b")]].build();
        assert_eq!(node.component, Component::VStack);
        assert_eq!(node.children.len(), 2);
        assert_eq!(
            node.children[0].component,
            Component::Text { text: "a".into() }
        );
        assert_eq!(node.children[1].component, Component::HStack);
        assert_eq!(node.children[1].children.len(), 1);
    }

    #[test]
    fn macros_accept_empty_and_trailing_comma() {
        let empty = vstack![].build();
        assert!(empty.children.is_empty());
        let trailing = hstack![text("x"),].build();
        assert_eq!(trailing.children.len(), 1);
    }

    #[test]
    fn icon_builds_icon_component_with_canonical_name() {
        let node = icon(IconName::Play).build();
        assert_eq!(node.component, Component::Icon);
        assert_eq!(
            node.string_properties.get(&property_id::ICON_NAME),
            Some(&String::from("play"))
        );
    }

    #[test]
    fn icon_name_canonical_matches_catalog() {
        assert_eq!(IconName::Home.canonical(), "home");
        assert_eq!(IconName::SkipForward.canonical(), "skip-forward");
        assert_eq!(IconName::VolumeMute.canonical(), "volume-mute");
    }

    #[test]
    fn icon_size_and_tint_apply_like_text() {
        let node = icon(IconName::Search)
            .modifiers((FontSize(20.0), ForegroundStyle(Color::argb(0xFF_00_00_00))))
            .build();
        assert_eq!(
            node.properties.get(&property_id::FONT_SIZE),
            Some(&20.0f32.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::COLOR),
            Some(&0xFF_00_00_00u32)
        );
    }

    #[test]
    fn any_modifier_applies_to_any_view() {
        // FontSize on a stack is "allowed and ignored" — property is emitted.
        let stack = vstack![].modifiers(FontSize(24.0)).build();
        assert_eq!(
            stack.properties.get(&property_id::FONT_SIZE),
            Some(&24.0f32.to_bits())
        );
    }

    #[test]
    fn font_predefined_typography_emits_text_style() {
        let node = text("T").modifiers(Font::headline()).build();
        assert_eq!(
            node.properties.get(&property_id::TEXT_STYLE),
            Some(&(TextStyle::Headline.code() as f32).to_bits())
        );
    }

    #[test]
    fn font_custom_emits_family_and_size() {
        let node = text("T").modifiers(Font::custom("Georgia", 20.0)).build();
        assert_eq!(
            node.string_properties.get(&property_id::FONT_FAMILY),
            Some(&String::from("Georgia"))
        );
        assert_eq!(
            node.properties.get(&property_id::FONT_SIZE),
            Some(&20.0f32.to_bits())
        );
        assert!(!node.properties.contains_key(&property_id::TEXT_STYLE));
    }

    #[test]
    fn font_custom_full_emits_every_axis() {
        let node = text("T")
            .modifiers(Font::custom_full("Georgia", 20.0, 700.0, FontDesign::Serif))
            .build();
        assert_eq!(
            node.string_properties.get(&property_id::FONT_FAMILY),
            Some(&String::from("Georgia"))
        );
        assert_eq!(
            node.properties.get(&property_id::FONT_SIZE),
            Some(&20.0f32.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::FONT_WEIGHT),
            Some(&700.0f32.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::FONT_DESIGN),
            Some(&(FontDesign::Serif.code() as f32).to_bits())
        );
    }

    #[test]
    fn font_family_and_design_modifiers() {
        let node = text("T")
            .modifiers((FontFamily("Inter"), FontDesign::Monospaced))
            .build();
        assert_eq!(
            node.string_properties.get(&property_id::FONT_FAMILY),
            Some(&String::from("Inter"))
        );
        assert_eq!(
            node.properties.get(&property_id::FONT_DESIGN),
            Some(&(FontDesign::Monospaced.code() as f32).to_bits())
        );
    }

    #[test]
    fn custom_modifier_composes_core_modifiers() {
        struct Card;
        impl ViewModifier for Card {
            fn apply(&self, node: &mut Node) {
                Padding(16.0).apply(node);
                Background(Color::argb(0xFF_EEEEEE)).apply(node);
                ForegroundStyle(Color::argb(0xFF_000000)).apply(node);
            }
        }

        let text = text("A").modifiers(Card).build();
        assert_eq!(
            text.properties.get(&property_id::PADDING),
            Some(&16.0f32.to_bits())
        );
        assert_eq!(
            text.properties.get(&property_id::BACKGROUND_COLOR),
            Some(&0xFF_EEEEEE)
        );

        let stack = vstack![].modifiers(Card).build();
        assert_eq!(
            stack.properties.get(&property_id::BACKGROUND_COLOR),
            Some(&0xFF_EEEEEE)
        );
    }

    #[test]
    fn modifiers_apply_innermost_first() {
        let node = Text::new("x")
            .modifiers((Padding(4.0), Padding(8.0)))
            .build();
        // Innermost wins: first Padding(4), then Padding(8) overwrites.
        assert_eq!(
            node.properties.get(&property_id::PADDING),
            Some(&8.0f32.to_bits())
        );
    }

    #[test]
    fn assign_ids_is_pre_order_sequential() {
        let mut root = vstack![text("a"), hstack![text("b")]].build();
        assign_ids(&mut root, &mut 1);
        assert_eq!(root.id, 1);
        assert_eq!(root.children[0].id, 2);
        assert_eq!(root.children[1].id, 3);
        assert_eq!(root.children[1].children[0].id, 4);
    }

    #[test]
    fn frame_emits_width_height_alignment_as_properties() {
        use pathland_core::size;
        let node = text("x")
            .modifiers(Frame::new(
                Some(size::FILL),
                Some(24.0),
                Some(Align::Center),
            ))
            .build();
        assert_eq!(
            node.properties.get(&property_id::WIDTH),
            Some(&size::FILL.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::HEIGHT),
            Some(&24.0f32.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::ALIGNMENT),
            Some(&(Align::Center.value() as f32).to_bits())
        );
    }

    #[test]
    fn frame_without_axis_omits_that_property() {
        let node = text("x").modifiers(Frame::width(100.0)).build();
        assert_eq!(
            node.properties.get(&property_id::WIDTH),
            Some(&100.0f32.to_bits())
        );
        assert!(!node.properties.contains_key(&property_id::HEIGHT));
        assert!(!node.properties.contains_key(&property_id::ALIGNMENT));
    }

    #[test]
    fn frame_infinite_hint_normalizes_to_fill() {
        use pathland_core::size;
        // SwiftUI `frame(maxWidth: .infinity, maxHeight: .infinity)`.
        let node = text("x")
            .modifiers(Frame::new(
                Some(f32::INFINITY),
                Some(f32::INFINITY),
                Some(Align::Leading),
            ))
            .build();
        assert_eq!(
            node.properties.get(&property_id::WIDTH),
            Some(&size::FILL.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::HEIGHT),
            Some(&size::FILL.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::ALIGNMENT),
            Some(&(Align::Leading.value() as f32).to_bits())
        );
        // Negative infinity behaves the same; finite values are untouched.
        let node = text("x")
            .modifiers(Frame::new(Some(f32::NEG_INFINITY), Some(24.0), None))
            .build();
        assert_eq!(
            node.properties.get(&property_id::WIDTH),
            Some(&size::FILL.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::HEIGHT),
            Some(&24.0f32.to_bits())
        );
    }

    #[test]
    fn pointer_events_modifier_sets_listener_mask() {
        let mask = pathland_core::listener::POINTER_DOWN | pathland_core::listener::POINTER_UP;
        let node = text("x").modifiers(PointerEvents(mask)).build();
        assert_eq!(
            node.properties.get(&property_id::EVENT_LISTENERS),
            Some(&mask)
        );
    }

    #[test]
    fn tap_gesture_declares_listeners_and_stores_callback() {
        let node = text("x").modifiers(TapGesture::new(|| {})).build();
        assert_eq!(
            node.properties.get(&property_id::EVENT_LISTENERS),
            Some(&(pathland_core::listener::POINTER_DOWN | pathland_core::listener::POINTER_UP))
        );
        assert_eq!(node.gestures.len(), 1);
    }

    #[test]
    fn tap_gesture_works_on_any_view() {
        assert_eq!(
            vstack![]
                .modifiers(TapGesture::new(|| {}))
                .build()
                .gestures
                .len(),
            1
        );
        assert_eq!(
            text("a")
                .modifiers(TapGesture::new(|| {}))
                .build()
                .gestures
                .len(),
            1
        );
        assert_eq!(
            hstack![]
                .modifiers(TapGesture::new(|| {}))
                .build()
                .gestures
                .len(),
            1
        );
    }

    #[test]
    fn tap_gesture_ors_into_existing_listener_mask() {
        let node = text("x")
            .modifiers((
                PointerEvents(pathland_core::listener::POINTER_MOVE),
                TapGesture::new(|| {}),
            ))
            .build();
        assert_eq!(
            node.properties.get(&property_id::EVENT_LISTENERS),
            Some(
                &(pathland_core::listener::POINTER_MOVE
                    | pathland_core::listener::POINTER_DOWN
                    | pathland_core::listener::POINTER_UP)
            )
        );
    }

    #[test]
    fn collect_tap_handlers_maps_ids_to_callbacks() {
        let mut root = vstack![text("a").modifiers(TapGesture::new(|| {})), text("b")].build();
        assign_ids(&mut root, &mut 1);
        let mut map = BTreeMap::new();
        collect_tap_handlers(&root, &mut map);
        // root=1, "a"=2 (has tap), "b"=3 (no tap).
        assert!(map.contains_key(&2));
        assert!(!map.contains_key(&1));
        assert!(!map.contains_key(&3));
    }

    #[test]
    fn grid_config_emits_counts() {
        let node = Grid::with(|g| {
            g.columns(2.0).rows(3.0).spacing(4.0);
        })
        .children(vec![Box::new(text("a"))])
        .build();
        assert_eq!(node.component, Component::Grid);
        assert_eq!(
            node.properties.get(&property_id::GRID_COLUMNS),
            Some(&2.0f32.to_bits())
        );
        assert_eq!(
            node.properties.get(&property_id::GRID_ROWS),
            Some(&3.0f32.to_bits())
        );
    }

    #[test]
    fn image_source_sets_string_property() {
        let node = image("/a/b.png").build();
        assert_eq!(
            node.string_properties
                .get(&property_id::IMAGE_SOURCE)
                .map(String::as_str),
            Some("/a/b.png")
        );
    }

    #[test]
    fn text_binds_to_a_signal() {
        let engine = Engine::new();
        let label = engine.signal(String::from("hi"));
        let id = label.id();
        let node = Text::with(|t| {
            t.text_signal(label);
        })
        .build();
        assert_eq!(node.text_binding, Some(id));
    }

    #[test]
    fn property_binds_to_a_signal() {
        let engine = Engine::new();
        let size = engine.signal(20.0f32);
        let id = size.id();
        let node = Text::new("x").modifiers(FontSize(size)).build();
        assert_eq!(node.property_bindings.get(&property_id::FONT_SIZE), Some(&id));
    }

    #[test]
    fn container_spacing_accepts_a_signal() {
        let engine = Engine::new();
        let spacing = engine.signal(4.0f32);
        let id = spacing.id();
        let node = VStack::with(|s| {
            s.spacing(spacing);
        })
        .build();
        assert_eq!(node.property_bindings.get(&property_id::SPACING), Some(&id));
    }

    #[test]
    fn computed_binds_text() {
        let engine = Engine::new();
        let n = engine.signal(2.0f32);
        let nc = n.clone();
        let label = engine.computed(move || {
            String::from(if nc.get().unwrap() > 1.0 { "big" } else { "small" })
        });
        let id = label.id();
        let node = Text::with(|t| {
            t.text_signal(label);
        })
        .build();
        assert_eq!(node.text_binding, Some(id));
    }

    #[test]
    fn text_field_two_way_binding_writes_the_signal() {
        let engine = Engine::new();
        let name = engine.signal(String::from("initial"));
        let node = TextField::with(|t| {
            t.placeholder("Name");
            t.text(name.clone());
        })
        .build();
        assert_eq!(node.text_binding, Some(name.id()));
        assert!(node.properties.contains_key(&property_id::BINDING_ID));

        let mut handlers = InputHandlers::default();
        collect_input_handlers(&node, &mut handlers);
        (handlers.text.get(&0).unwrap().borrow_mut())("updated");
        assert_eq!(name.get(), Some(String::from("updated")));
    }

    #[test]
    fn toggle_two_way_binding_writes_the_signal() {
        let engine = Engine::new();
        let on = engine.signal(false);
        let node = Toggle::with(|t| {
            t.is_on(on.clone());
        })
        .build();
        assert_eq!(
            node.property_bindings.get(&property_id::SELECTED),
            Some(&on.id())
        );

        let mut handlers = InputHandlers::default();
        collect_input_handlers(&node, &mut handlers);
        (handlers.value.get(&0).unwrap().borrow_mut())(1.0);
        assert_eq!(on.get(), Some(true));
    }

    #[test]
    fn slider_two_way_binding_reads_initial_and_writes() {
        let engine = Engine::new();
        let value = engine.signal(5.0f32);
        let node = Slider::with(|s| {
            s.min(0.0);
            s.max(10.0);
            s.bind(value.clone());
        })
        .build();
        // The initial value comes from the signal.
        assert_eq!(
            node.properties.get(&property_id::VALUE),
            Some(&5.0f32.to_bits())
        );
        assert_eq!(
            node.property_bindings.get(&property_id::VALUE),
            Some(&value.id())
        );

        let mut handlers = InputHandlers::default();
        collect_input_handlers(&node, &mut handlers);
        (handlers.value.get(&0).unwrap().borrow_mut())(7.5);
        assert_eq!(value.get(), Some(7.5));
    }

    #[test]
    fn button_action_wires_a_tap() {
        let node = Button::with(|b| {
            b.label("Go");
            b.action(|| {});
        })
        .build();
        let listeners = node
            .properties
            .get(&property_id::EVENT_LISTENERS)
            .copied()
            .unwrap_or(0);
        assert!(listeners & pathland_core::listener::POINTER_DOWN != 0);
        let mut taps = BTreeMap::new();
        collect_tap_handlers(&node, &mut taps);
        assert!(taps.contains_key(&0));
    }

    #[test]
    fn default_button_style_keeps_the_native_path() {
        let node = Button::with(|b| {
            b.label("Go");
        })
        .build();
        assert_eq!(node.component, Component::Button { label: "Go".into() });
        assert!(node.children.is_empty(), "no content child by default");
    }

    #[test]
    fn button_style_supplies_the_content_child() {
        let node = Button::with(|b| {
            b.label("Go");
        })
        .button_style(BorderedButtonStyle)
        .build();
        // The style content is the button's single child (Composite Override).
        assert_eq!(node.children.len(), 1);
        assert_eq!(
            node.children[0].component,
            Component::Text { text: "Go".into() }
        );
        assert_eq!(
            node.children[0].properties.get(&property_id::BORDER_WIDTH),
            Some(&1.0f32.to_bits())
        );
    }

    #[test]
    fn custom_button_style_overrides_content() {
        struct BadgeStyle;
        impl ButtonStyle for BadgeStyle {
            fn make_body(&self, config: &ButtonConfig) -> Option<Box<dyn View>> {
                Some(Box::new(Text::with(|t| {
                    t.text(alloc::format!("[{}]", config.label));
                })))
            }
        }
        let node = Button::with(|b| {
            b.label("Go");
        })
        .button_style(BadgeStyle)
        .build();
        assert_eq!(
            node.children[0].component,
            Component::Text { text: "[Go]".into() }
        );
    }

    #[test]
    fn conditional_selects_branch() {
        let engine = Engine::new();
        let show = engine.signal(true);
        let cond = Conditional::when(show.as_readonly(), Text::new("A"), Text::new("B"));
        assert_eq!(cond.build().component, Component::Text { text: "A".into() });
        show.set(false);
        assert_eq!(cond.build().component, Component::Text { text: "B".into() });
    }

    #[test]
    fn route_table_captures_params() {
        let table = RouteTable::new()
            .route("/", |_| Box::new(Text::new("home")))
            .route("/users/:id", |p| {
                Box::new(Text::with(|t| {
                    t.text(alloc::format!("user {}", p.get("id").unwrap()));
                }))
            })
            .fallback(|_| Box::new(Text::new("404")));
        assert_eq!(
            table.build("/").build().component,
            Component::Text { text: "home".into() }
        );
        assert_eq!(
            table.build("/users/42").build().component,
            Component::Text { text: "user 42".into() }
        );
        assert_eq!(
            table.build("/nope").build().component,
            Component::Text { text: "404".into() }
        );
    }

    #[test]
    fn router_push_pop_navigate_replace() {
        let engine = Engine::new();
        let path = engine.signal(String::from("/"));
        let router = Router::new(path);
        assert_eq!(router.path(), "/");
        router.push("/a");
        assert_eq!(router.path(), "/a");
        assert_eq!(router.depth(), 1);
        router.push("/b");
        assert_eq!(router.depth(), 2);
        router.pop();
        assert_eq!(router.path(), "/a");
        router.navigate("/c");
        assert_eq!(router.path(), "/c");
        router.replace("/d");
        assert_eq!(router.path(), "/d");
        assert_eq!(router.depth(), 1, "replace leaves the back-stack");
    }

    #[test]
    fn navigation_container_builds_destination_and_route() {
        let engine = Engine::new();
        let path = engine.signal(String::from("/a"));
        let router = Rc::new(Router::new(path));
        let table = RouteTable::new()
            .route("/a", |_| Box::new(Text::new("A")))
            .route("/b", |_| Box::new(Text::new("B")));
        let container = NavigationContainer::new(router.clone(), table);
        let node = container.build();
        assert_eq!(
            node.string_properties.get(&property_id::ROUTE).map(String::as_str),
            Some("/a")
        );
        assert_eq!(node.children[0].component, Component::Text { text: "A".into() });

        router.push("/b");
        let node = container.build();
        assert_eq!(
            node.string_properties.get(&property_id::ROUTE).map(String::as_str),
            Some("/b")
        );
        assert_eq!(node.children[0].component, Component::Text { text: "B".into() });
        assert_eq!(
            node.properties.get(&property_id::NAV_DEPTH),
            Some(&1u32)
        );
    }

    #[test]
    fn navigation_link_pushes_on_tap() {
        let engine = Engine::new();
        let path = engine.signal(String::from("/"));
        let router = Rc::new(Router::new(path));
        let node = NavigationLink::of("Go", router.clone(), "/next").build();
        let mut taps = BTreeMap::new();
        collect_tap_handlers(&node, &mut taps);
        (taps.get(&0).unwrap().borrow_mut())();
        assert_eq!(router.path(), "/next");
        assert_eq!(router.depth(), 1);
    }

    #[test]
    fn static_and_chained_entries_agree() {
        let a = VStack::modifiers(Padding(4.0))
            .children(vec![Box::new(text("a"))])
            .with(|v| {
                v.spacing(2.0);
            })
            .build();
        let b = VStack::with(|v| {
            v.spacing(2.0);
        })
        .modifiers(Padding(4.0))
        .children(vec![Box::new(text("a"))])
        .build();
        assert_eq!(a, b);
    }
}

#[cfg(test)]
mod viewthatfits_tests {
    use super::*;

    #[test]
    fn fit_slot_builds_component_query_and_only_the_selected_child() {
        let view = ViewThatFits::new(vec![
            Fit::new(Text::new("wide"), 640.0),
            Fit::any(Text::new("compact")),
        ]);
        let mut root = view.build();
        let mut next = 1;
        pathland_engine::assign_ids(&mut root, &mut next);

        assert_eq!(root.component, Component::ViewThatFits);
        let query = root.list_properties.get(&property_id::FIT_QUERY).unwrap();
        assert_eq!(query.as_slice(), &[0.0, 640.0]);
        assert_eq!(root.children.len(), 1, "only the selected candidate builds");
    }

    #[test]
    fn with_fit_selects_the_requested_candidate() {
        let view = ViewThatFits::new(vec![
            Fit::new(Text::new("wide"), 640.0),
            Fit::any(Text::new("compact")),
        ])
        .with_fit(1);
        let node = view.build();
        assert_eq!(node.children.len(), 1);
        assert!(
            node.children[0].component
                == Component::Text {
                    text: "wide".into()
                }
        );
    }
}

#[cfg(test)]
mod scrollview_tests {
    use super::*;

    #[test]
    fn horizontal_axis_emits_scroll_axis() {
        let node = ScrollView::new().axis(ScrollAxis::Horizontal).build();
        assert_eq!(
            node.properties.get(&property_id::SCROLL_AXIS).copied(),
            Some((1.0f32).to_bits())
        );
    }

    #[test]
    fn vertical_axis_is_the_default_and_omits_the_property() {
        let node = ScrollView::new().build();
        assert!(node.properties.get(&property_id::SCROLL_AXIS).is_none());
    }
}

#[cfg(test)]
mod list_tests {
    use super::*;

    #[test]
    fn static_list_is_a_scroll_view_over_semantic_rows() {
        let node = List::children(vec![Box::new(text("a")), Box::new(text("b"))]).build();
        assert_eq!(node.component, Component::ScrollView);
        assert_eq!(
            node.token_properties.get(&property_id::BACKGROUND_COLOR),
            Some(&String::from("list.background"))
        );
        let rows = &node.children[0];
        assert_eq!(rows.component, Component::VStack);
        assert_eq!(
            rows.properties.get(&property_id::ROLE).copied(),
            Some((pathland_core::role::LIST as f32).to_bits())
        );
        assert_eq!(rows.children.len(), 2);
        let first = &rows.children[0];
        assert_eq!(
            first.properties.get(&property_id::ROLE).copied(),
            Some((pathland_core::role::LIST_ITEM as f32).to_bits())
        );
        assert_eq!(first.children.len(), 2, "row + separator");
        assert_eq!(
            first.children[1].token_properties.get(&property_id::COLOR),
            Some(&String::from("list.separator"))
        );
    }

    #[test]
    fn inset_grouped_list_uses_group_tokens() {
        let node = List::children(vec![Box::new(text("a"))])
            .list_style(InsetGroupedListStyle)
            .build();
        let outer = &node.children[0];
        assert_eq!(
            outer.token_properties.get(&property_id::PADDING),
            Some(&String::from("list.group.inset"))
        );
        let card = &outer.children[0];
        assert_eq!(
            card.token_properties.get(&property_id::BACKGROUND_COLOR),
            Some(&String::from("list.group.background"))
        );
        assert_eq!(
            card.token_properties.get(&property_id::BORDER_RADIUS),
            Some(&String::from("list.group.radius"))
        );
        assert_eq!(
            card.properties.get(&property_id::CLIPS_TO_BOUNDS).copied(),
            Some(1)
        );
    }

    #[test]
    fn sidebar_list_uses_sidebar_tokens() {
        let node = List::children(vec![Box::new(text("a"))])
            .list_style(SidebarListStyle)
            .build();
        assert_eq!(
            node.token_properties.get(&property_id::BACKGROUND_COLOR),
            Some(&String::from("list.sidebar.background"))
        );
        let rows = &node.children[0];
        assert_eq!(
            rows.token_properties.get(&property_id::BACKGROUND_COLOR),
            Some(&String::from("list.sidebar.background"))
        );
        assert_eq!(
            rows.token_properties.get(&property_id::COLOR),
            Some(&String::from("list.sidebar.foreground"))
        );
    }

    #[test]
    fn lazy_list_adds_the_style_overhead_to_the_item_extent() {
        let items: Vec<u32> = (0..4).collect();
        let foreach = ForEach::new(items, |_, _| Box::new(text("row"))).item_extent(44.0);
        let node = List::children(vec![Box::new(foreach)]).build();
        let lazy = &node.children[0];
        assert_eq!(lazy.component, Component::LazyVStack);
        assert_eq!(
            lazy.properties.get(&property_id::ITEM_EXTENT).copied(),
            Some((44.0 + LIST_ROW_OVERHEAD).to_bits())
        );
        assert_eq!(
            lazy.properties.get(&property_id::ROLE).copied(),
            Some((pathland_core::role::LIST as f32).to_bits())
        );
        assert_eq!(
            lazy.children[0].properties.get(&property_id::ROLE).copied(),
            Some((pathland_core::role::LIST_ITEM as f32).to_bits())
        );
    }

    #[test]
    fn selected_modifier_sets_the_semantic_property() {
        let node = text("a").modifiers(Selected(true)).build();
        assert_eq!(
            node.properties.get(&property_id::SELECTED).copied(),
            Some(1)
        );
    }

    #[test]
    fn list_style_is_environment_scoped() {
        let node = vstack![List::children(vec![Box::new(text("a"))])
            .list_style(SidebarListStyle)]
        .list_style(InsetGroupedListStyle)
        .build();
        let list = &node.children[0];
        let rows = &list.children[0];
        assert_eq!(
            rows.token_properties.get(&property_id::BACKGROUND_COLOR),
            Some(&String::from("list.sidebar.background"))
        );
    }
}

#[cfg(test)]
mod media_tests {
    use super::*;
    use pathland_core::{init_memory, value_type, Guest, Host, MemoryLayout};

    // @ref spec/MEDIA.md#1-the-model [tests]
    #[test]
    fn video_surface_links_its_controller() {
        let engine = Engine::new();
        let rt = engine.runtime();
        let player = Rc::new(MediaController::with_source(&rt, "/assets/clip.mp4"));
        let mut tree = vstack![player.attach(), Video::new(player.clone())].build();
        assign_ids(&mut tree, &mut 1);

        let controller = &tree.children[0];
        let surface = &tree.children[1];
        assert_eq!(controller.component, Component::MediaController);
        assert_eq!(surface.component, Component::Video);
        assert_eq!(controller.id, 2);
        assert_eq!(
            surface.properties.get(&property_id::MEDIA_CONTROLLER_ID),
            Some(&controller.id),
            "the surface points at the (pinned) controller node"
        );
        assert!(
            controller
                .string_bindings
                .contains_key(&property_id::MEDIA_SOURCE),
            "the resource is a reactive STRING binding"
        );
        assert!(
            controller
                .property_bindings
                .contains_key(&property_id::PLAYBACK_STATE),
            "the transport commands are bound"
        );
    }

    // @ref spec/MEDIA.md#5-structural-swaps-the-motivating-contract [tests] — ID stability, not renderer playback continuity
    #[test]
    fn controller_id_is_pinned_across_a_structural_swap() {
        let engine = Engine::new();
        let rt = engine.runtime();
        let player = Rc::new(MediaController::with_source(&rt, "/a.mp3"));

        let mut first = vstack![player.attach(), Video::new(player.clone())].build();
        assign_ids(&mut first, &mut 1);
        let pinned = first.children[0].id;
        assert_eq!(pinned, 2);

        // A node is inserted *before* the marker (a band swap). The controller
        // keeps its id, so playback is not restarted.
        let mut second = vstack![text("new"), player.attach(), Video::new(player.clone())].build();
        assign_ids(&mut second, &mut 1);
        assert_eq!(second.children[1].id, pinned, "the playback key is stable");
        assert_eq!(
            second.children[2]
                .properties
                .get(&property_id::MEDIA_CONTROLLER_ID),
            Some(&pinned)
        );
        assert_ne!(second.children[0].id, pinned, "no other node reuses it");
    }

    /// A custom `VideoStyle` supplies the surface's content (Composite Override
    /// Mode); the default `NativeVideoStyle` keeps it a leaf (native controls).
    #[test]
    fn video_style_supplies_the_surface_content() {
        struct ControlsStyle;
        impl VideoStyle for ControlsStyle {
            fn make_body(&self, config: &VideoStyleConfig) -> Option<Box<dyn View>> {
                // A style may read the surface's controller for its own controls.
                assert!(config.controller().is_some(), "the config carries the controller");
                Some(Box::new(Text::new("controls")))
            }
        }

        let engine = Engine::new();
        let rt = engine.runtime();
        let player = Rc::new(MediaController::with_source(&rt, "/clip.mp4"));

        let native = Video::new(player.clone()).build();
        assert_eq!(native.component, Component::Video);
        assert!(native.children.is_empty(), "the native style adds no content");

        let styled = Video::new(player.clone())
            .video_style(ControlsStyle)
            .build();
        assert_eq!(styled.component, Component::Video, "the control keeps its component");
        assert_eq!(styled.children.len(), 1, "the style's content is the surface's child");
        assert_eq!(
            styled.children[0].component,
            Component::Text {
                text: "controls".into()
            }
        );
        assert!(
            styled.media_controller.is_some(),
            "the media binding survives a custom style"
        );
    }

    #[test]
    fn media_source_binding_emits_the_controller_and_re_emits_on_change() {
        let mut engine = Engine::new();
        let rt = engine.runtime();
        let player = Rc::new(MediaController::with_source(&rt, "/track1.mp3"));
        let source = player.source_signal();
        let mut tree = vstack![player.attach(), Video::new(player.clone())].build();
        assign_ids(&mut tree, &mut 1);

        let layout = MemoryLayout::default();
        let mut mem = std::vec![0u8; layout.total_bytes()];
        init_memory(&mut mem, &layout);

        // Frame 1: mount. The controller node emits its transport properties.
        let mount_ops: std::vec::Vec<(u32, u32)> = {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            engine.emit(&tree, &mut guest).unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            let frames = host.frames();
            assert_eq!(frames.len(), 1);
            frames[0]
                .opcodes()
                .map(|op| (op.a, op.b))
                .collect()
        };
        assert!(
            mount_ops
                .iter()
                .any(|(_, b)| (b & 0xFFFF) == property_id::MEDIA_SOURCE as u32),
            "the controller emits its `MEDIA_SOURCE`"
        );
        assert!(
            mount_ops
                .iter()
                .any(|(_, b)| (b & 0xFFFF) == property_id::PLAYBACK_STATE as u32),
            "the controller emits its transport state"
        );

        // A track change re-emits only the controller's `MEDIA_SOURCE`.
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            let emitted = engine
                .set_signal(
                    source.id(),
                    SignalValue::Str("/track2.mp3".into()),
                    &mut guest,
                )
                .unwrap();
            assert_eq!(emitted, 1, "exactly one property re-emitted");
            guest.end_frame();
        }

        // The mount frame was already consumed above, so the reader sees only
        // the delta frame.
        let mut host = Host::new(&mut mem, &layout);
        let frames = host.frames();
        assert_eq!(frames.len(), 1, "the source change is its own frame");
        let delta: std::vec::Vec<_> = frames[0].opcodes().collect();
        assert_eq!(delta.len(), 1, "one opcode: the changed source property");
        let bytes = delta[0].to_bytes();
        let b = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        assert_eq!(b & 0xFFFF, property_id::MEDIA_SOURCE as u32);
        assert_eq!(
            (b >> 16) as u8,
            value_type::STRING,
            "the resource rides the STRING value type"
        );
    }

    #[test]
    fn lazy_vstack_for_each_builds_only_the_window() {
        let foreach = ForEach::new((0..100).collect::<std::vec::Vec<_>>(), |item, _| {
            let label = std::format!("item-{item}");
            Box::new(Text::new(&label).modifiers(Frame::height(44.0)))
        });
        let window = foreach.window_handle();
        window.set((10, 3));

        let node = LazyVStack::children(vec![Box::new(foreach)]).build();
        assert_eq!(node.component, Component::LazyVStack);
        assert_eq!(
            node.properties.get(&property_id::ITEM_COUNT).copied(),
            Some(100)
        );
        assert_eq!(
            node.properties
                .get(&property_id::ITEM_EXTENT)
                .copied()
                .map(f32::from_bits),
            Some(44.0)
        );
        assert_eq!(
            node.properties
                .get(&property_id::FIRST_ITEM_INDEX)
                .copied(),
            Some(10)
        );
        assert_eq!(
            node.properties
                .get(&property_id::EVENT_LISTENERS)
                .copied(),
            Some(pathland_core::listener::VISIBLE_RANGE)
        );
        assert_eq!(node.children.len(), 3);
        assert_eq!(
            node.children[0].component,
            Component::Text {
                text: "item-10".into()
            }
        );
        assert_eq!(
            node.children[0]
                .properties
                .get(&property_id::HEIGHT)
                .copied()
                .map(f32::from_bits),
            Some(44.0)
        );
    }

    #[test]
    fn lazy_vstack_for_each_uses_variable_extents() {
        let extents = std::vec![40.0, 50.0, 60.0];
        let foreach = ForEach::new((0..3).collect::<std::vec::Vec<_>>(), |item, _| {
            let label = std::format!("item-{item}");
            Box::new(Text::new(&label).modifiers(Frame::height(44.0)))
        })
        .item_extents(extents.clone());
        let window = foreach.window_handle();
        window.set((0, 3));

        let node = LazyVStack::children(vec![Box::new(foreach)])
            .with(|c| {
                c.spacing(2.0);
            })
            .build();
        assert_eq!(
            node.properties.get(&property_id::ITEM_COUNT).copied(),
            Some(3)
        );
        assert_eq!(
            node.properties
                .get(&property_id::ITEM_EXTENT)
                .copied()
                .map(f32::from_bits),
            Some(50.0),
            "the default extent is the average"
        );
        assert_eq!(
            node.properties
                .get(&property_id::FIRST_ITEM_OFFSET)
                .copied()
                .map(f32::from_bits),
            Some(0.0)
        );
        assert_eq!(
            node.properties
                .get(&property_id::TOTAL_EXTENT)
                .copied()
                .map(f32::from_bits),
            Some(40.0 + 50.0 + 60.0 + 2.0 * 2.0)
        );
        assert_eq!(
            node.list_properties.get(&property_id::ITEM_EXTENTS),
            Some(&extents)
        );
        for (child, expected) in node.children.iter().zip(extents.iter()) {
            assert_eq!(
                child
                    .properties
                    .get(&property_id::HEIGHT)
                    .copied()
                    .map(f32::from_bits),
                Some(*expected)
            );
        }
    }

    #[test]
    fn lazy_visible_handle_prefetches_by_velocity() {
        let foreach = ForEach::new((0..100).collect::<std::vec::Vec<_>>(), |_, _| {
            Box::new(Text::new("x"))
        });
        let handle = foreach.visible_handle();
        // The first report uses the half-viewport base margin.
        handle.set_visible_range(0, 5, 16.0);
        assert_eq!(handle.window(), (0, 11));
        // A fast jump derives the learned + directional prefetch.
        handle.set_visible_range(50, 5, 2.0);
        assert_eq!(handle.window(), (41, 59));
        // The final report (same range) decays to the base margin.
        handle.set_visible_range(50, 5, 2.0);
        assert_eq!(handle.window(), (42, 21));
    }

    #[test]
    fn lazy_vgrid_for_each_builds_a_row_window() {
        let foreach = ForEach::new((0..100).collect::<std::vec::Vec<_>>(), |item, _| {
            let label = std::format!("cell-{item}");
            Box::new(Text::new(&label).modifiers(Frame::height(44.0)))
        });
        let window = foreach.window_handle();
        window.set((10, 3));

        let node = LazyVGrid::children(vec![Box::new(foreach)])
            .with(|c| {
                c.columns(3.0);
            })
            .build();
        assert_eq!(node.component, Component::LazyVGrid);
        assert_eq!(
            node.properties.get(&property_id::ITEM_COUNT).copied(),
            Some(34),
            "ceil(100 cells / 3 columns)"
        );
        assert_eq!(
            node.properties
                .get(&property_id::ITEM_EXTENT)
                .copied()
                .map(f32::from_bits),
            Some(44.0)
        );
        assert_eq!(
            node.properties
                .get(&property_id::FIRST_ITEM_INDEX)
                .copied(),
            Some(10)
        );
        assert_eq!(node.children.len(), 9, "3 rows * 3 cells");
        assert_eq!(
            node.children[0].component,
            Component::Text {
                text: "cell-30".into()
            }
        );
    }

    #[test]
    fn lazy_hgrid_for_each_builds_a_column_window() {
        let foreach = ForEach::new((0..100).collect::<std::vec::Vec<_>>(), |item, _| {
            let label = std::format!("cell-{item}");
            Box::new(Text::new(&label).modifiers(Frame::width(80.0)))
        });
        let window = foreach.window_handle();
        window.set((2, 2));

        let node = LazyHGrid::children(vec![Box::new(foreach)])
            .with(|c| {
                c.rows(3.0);
            })
            .build();
        assert_eq!(node.component, Component::LazyHGrid);
        assert_eq!(
            node.properties.get(&property_id::ITEM_COUNT).copied(),
            Some(34)
        );
        assert_eq!(
            node.properties
                .get(&property_id::ITEM_EXTENT)
                .copied()
                .map(f32::from_bits),
            Some(80.0)
        );
        assert_eq!(
            node.properties
                .get(&property_id::FIRST_ITEM_INDEX)
                .copied(),
            Some(2)
        );
        assert_eq!(node.children.len(), 6, "2 columns * 3 cells");
        assert_eq!(
            node.children[0].component,
            Component::Text {
                text: "cell-6".into()
            }
        );
    }

    #[test]
    fn lazy_window_slide_reemits_the_window() {
        use pathland_core::{init_memory, Guest, Host, MemoryLayout};

        let foreach = ForEach::new((0..100).collect::<std::vec::Vec<_>>(), |item, _| {
            let label = std::format!("item-{item}");
            Box::new(Text::new(&label).modifiers(Frame::height(44.0)))
        });
        let window = foreach.window_handle();
        window.set((0, 3));
        let view = LazyVStack::children(vec![Box::new(foreach)]);
        let mut tree = view.build();
        assign_ids(&mut tree, &mut 1);

        let mut engine = Engine::new();
        let layout = MemoryLayout::default();
        let mut mem = std::vec![0u8; layout.total_bytes()];
        init_memory(&mut mem, &layout);

        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            engine.emit(&tree, &mut guest).unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            let _ = host.frames();
        }

        window.set((10, 3));
        let mut tree = view.build();
        assign_ids(&mut tree, &mut 1);
        let delta: std::vec::Vec<_> = {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            engine.emit(&tree, &mut guest).unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            let frames = host.frames();
            frames[0].opcodes().collect()
        };

        assert!(delta.iter().any(|op| {
            op.category() == pathland_core::category::PARAMETER
                && op.command() == pathland_core::parameter::SET_PROPERTY
                && op.a() == 1
                && (op.b() & 0xFFFF) == property_id::FIRST_ITEM_INDEX as u32
        }), "the window start is re-emitted");
        let text_updates = delta
            .iter()
            .filter(|op| {
                op.category() == pathland_core::category::PARAMETER
                    && op.command() == pathland_core::parameter::SET_TEXT
            })
            .count();
        assert_eq!(text_updates, 3, "each window row's text is updated");
    }

    #[test]
    fn lazy_window_slide_reconciles_by_item_key() {
        use pathland_core::{category, init_memory, parameter, Guest, Host, MemoryLayout};

        let foreach = ForEach::new((0..100).collect::<std::vec::Vec<_>>(), |item, _| {
            let label = std::format!("item-{item}");
            Box::new(Text::new(&label).modifiers(Frame::height(44.0)))
        });
        let window = foreach.window_handle();
        window.set((0, 4));
        let view = LazyVStack::children(vec![Box::new(foreach)]);
        let mut tree = view.build();
        assign_ids(&mut tree, &mut 1);

        let mut engine = Engine::new();
        let layout = MemoryLayout::default();
        let mut mem = std::vec![0u8; layout.total_bytes()];
        init_memory(&mut mem, &layout);
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            engine.emit(&tree, &mut guest).unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            let _ = host.frames();
        }

        // Slide by one: keys 1..3 stay in the window and keep their ids; only
        // item-4 is created and item-0 deleted.
        window.set((1, 4));
        let mut tree = view.build();
        assign_ids(&mut tree, &mut 1);
        let (delta, texts) = {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            engine.emit(&tree, &mut guest).unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            let frames = host.frames();
            let frame = &frames[0];
            let ops: std::vec::Vec<_> = frame.opcodes().collect();
            let texts: std::vec::Vec<String> = ops
                .iter()
                .filter(|op| {
                    op.category() == category::PARAMETER
                        && op.command() == parameter::SET_TEXT
                })
                .map(|op| {
                    std::string::String::from_utf8(frame.arena_get(op.b()).unwrap().to_vec())
                        .unwrap()
                })
                .collect();
            (ops, texts)
        };

        assert_eq!(
            delta
                .iter()
                .filter(|op| {
                    op.category() == category::TREE
                        && op.command() == pathland_core::tree::CREATE_NODE
                })
                .count(),
            1,
            "only the newly entered row is created"
        );
        assert_eq!(
            delta
                .iter()
                .filter(|op| {
                    op.category() == category::TREE
                        && op.command() == pathland_core::tree::DELETE_NODE
                })
                .count(),
            1,
            "only the evicted row is deleted"
        );
        assert_eq!(texts, std::vec![std::string::String::from("item-4")]);
    }
}
