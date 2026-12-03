//! # pathland-render-gtk
//!
//! The Pathland **GTK4 renderer**. It consumes opcode frames (via
//! `pathland_render_core::RenderTree`) and maps them **incrementally** onto native GTK4
//! widgets — `GtkBox` for stacks, `GtkLabel` for text, `GtkButton` for buttons.
//!
//! This is the only place in the desktop path that touches GTK/glib/pango APIs.
//! Demos author their UI with the Pathland DSL and drive this renderer; they
//! never call GTK directly.
//!
//! ## Rust host
//!
//! `GtkRenderer::run(app_id, title, ring, on_event)` owns the `gtk::Application`
//! / `ApplicationWindow` / main loop, pumps the shared ring (frames in, events
//! out), and dispatches raw-input [`Event`]s back to the application.
//!
//! ## Java host
//!
//! The `pathland_gtk_*` C ABI (`capi` module) exposes the same renderer to a
//! foreign host (Java via JNA): `pathland_gtk_run(host, on_event)` runs GTK
//! in-process over the `pathland-view-native` host's shared ring.

mod capi;
mod layout;
mod tokens;

pub use pathland_render_core::{describe, render_tree_from_frame, HostNode, RenderTree};

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use libadwaita::prelude::*;
use libadwaita::NavigationView;
use gtk::{
    Align, Box as GtkBox, Button, EventControllerFocus, EventControllerKey, EventControllerMotion,
    GestureClick, Label, PropagationPhase,
};
use pathland_core::tokens::Scheme;
use pathland_core::{category, component_type, key, listener, meta, property_id, Event, Frame};
use pathland_core_transport::{DriverTransport, FrameSource, OpcodeBatch, RingTransport, TransportError};
use glib::translate::IntoGlib;
use gstreamer as gst;
use gstreamer::prelude::*;

/// The bidirectional transport surface the renderer pumps: frames in
/// (guest → host) and events out (host → guest).
///
/// The renderer **never drains events** — it only writes them as `EVENT`
/// opcodes. The host (application) drains the event ring itself, so raw inputs
/// return to the app through the opcode engine, symmetric with how frames flow
/// to the renderer.
pub trait Pump {
    /// Read the next guest → host frame.
    fn next_frame(&mut self) -> Result<Option<OpcodeBatch<'_>>, TransportError>;
    /// Write a host → guest raw input as an `EVENT` opcode.
    fn send_input(&mut self, event: &Event) -> Result<(), TransportError>;
}

impl Pump for RingTransport {
    fn next_frame(&mut self) -> Result<Option<OpcodeBatch<'_>>, TransportError> {
        FrameSource::next_frame(self)
    }
    fn send_input(&mut self, event: &Event) -> Result<(), TransportError> {
        DriverTransport::send_input(self, event)
    }
}

/// Runtime metadata for a windowed lazy stack (ADR-0014), shared with the
/// scroll adjustment handlers.
#[derive(Clone)]
struct LazyInfo {
    count: u32,
    extent: f32,
    first: u32,
    spacing: f32,
    vertical: bool,
    /// Per-item main-axis extents for the emitted window (`ITEM_EXTENTS`).
    extents: Vec<f32>,
    /// The main-axis offset of the first emitted item.
    first_offset: f32,
    /// The exact total main-axis content extent.
    total_extent: f32,
    last_first: u32,
    last_count: u32,
}

impl LazyInfo {
    fn from_node(node: &HostNode) -> Self {
        Self {
            count: node.u32_property(property_id::ITEM_COUNT, 0),
            extent: node.f32_property(property_id::ITEM_EXTENT, 0.0),
            first: node.u32_property(property_id::FIRST_ITEM_INDEX, 0),
            spacing: node.f32_property(property_id::SPACING, 0.0).max(0.0),
            vertical: matches!(
                node.component_type,
                component_type::LAZY_VSTACK | component_type::LAZY_VGRID
            ),
            extents: node
                .lists
                .get(&property_id::ITEM_EXTENTS)
                .cloned()
                .unwrap_or_default(),
            first_offset: node.f32_property(
                property_id::FIRST_ITEM_OFFSET,
                node.u32_property(property_id::FIRST_ITEM_INDEX, 0) as f32
                    * (node.f32_property(property_id::ITEM_EXTENT, 0.0)
                        + node.f32_property(property_id::SPACING, 0.0).max(0.0)),
            ),
            total_extent: node.f32_property(
                property_id::TOTAL_EXTENT,
                node.u32_property(property_id::ITEM_COUNT, 0) as f32
                    * node.f32_property(property_id::ITEM_EXTENT, 0.0)
                    + (node
                        .u32_property(property_id::ITEM_COUNT, 0)
                        .saturating_sub(1) as f32)
                        * node.f32_property(property_id::SPACING, 0.0).max(0.0),
            ),
            last_first: u32::MAX,
            last_count: u32::MAX,
        }
    }
}

fn is_lazy(node: &HostNode) -> bool {
    node.u32_property(property_id::ITEM_COUNT, 0) > 0
        && node.f32_property(property_id::ITEM_EXTENT, 0.0) > 0.0
}

fn is_lazy_grid(node: &HostNode) -> bool {
    is_lazy(node)
        && matches!(
            node.component_type,
            component_type::LAZY_VGRID | component_type::LAZY_HGRID
        )
}

/// Report a windowed lazy stack's visible range when it changes (spec/EVENTS.md
/// §Visible range). The lazy box is assumed to be the scroll view's direct
/// content (the common `ScrollView { LazyVStack { … } }` shape).
fn report_lazy_range(
    info: &Rc<RefCell<LazyInfo>>,
    sink: &Rc<RefCell<dyn FnMut(Event)>>,
    sw: &gtk::ScrolledWindow,
    target: u32,
    force: bool,
) {
    let vertical = info.borrow().vertical;
    let adj = if vertical { sw.vadjustment() } else { sw.hadjustment() };
    let start = adj.value().max(0.0) as f32;
    let end = start + adj.page_size() as f32;

    let (first, visible) = {
        let info = info.borrow();
        if info.count == 0 || info.extent <= 0.0 {
            return;
        }
        let stride = info.extent + info.spacing;
        if !info.extents.is_empty() {
            let mut cursor = info.first_offset;
            let mut first_visible = None;
            let mut last_visible = 0u32;
            for (index, value) in info.extents.iter().enumerate() {
                let item_start = cursor;
                let item_end = cursor + *value;
                if item_end > start && item_start < end {
                    if first_visible.is_none() {
                        first_visible = Some(info.first + index as u32);
                    }
                    last_visible = info.first + index as u32;
                }
                cursor = item_end + info.spacing;
            }
            match first_visible {
                Some(f) => (f, last_visible - f + 1),
                None => {
                    let estimate =
                        ((start - info.first_offset) / stride).floor().max(0.0) as u32;
                    let index = (info.first + estimate).min(info.count.saturating_sub(1));
                    (index, 1)
                }
            }
        } else {
            let first = ((start / stride).floor() as u32).min(info.count);
            let last = ((end / stride).ceil() as u32).min(info.count).max(first);
            (first, last - first)
        }
    };

    let previous = {
        let info = info.borrow();
        (info.last_first, info.last_count)
    };
    if !force && previous == (first, visible) {
        return;
    }
    {
        let mut info = info.borrow_mut();
        info.last_first = first;
        info.last_count = visible;
    }
    sink.borrow_mut()(Event::VisibleRange {
        target,
        first_index: first,
        count: visible,
    });
}

/// The scroll offset for `META::SCROLL_TO_ITEM` alignment (`0` nearest, `1`
/// start, `2` center, `3` end); `None` when already visible.
fn lazy_scroll_target(
    item_start: f32,
    item_extent: f32,
    viewport_start: f32,
    viewport_size: f32,
    alignment: u32,
) -> Option<f32> {
    let item_end = item_start + item_extent;
    match alignment {
        1 => Some(item_start),
        2 => Some(item_start - (viewport_size - item_extent).max(0.0) / 2.0),
        3 => Some(item_end - viewport_size),
        _ => {
            if item_start < viewport_start {
                Some(item_start)
            } else if item_end > viewport_start + viewport_size {
                Some(item_end - viewport_size)
            } else {
                None
            }
        }
    }
}

/// Map a GDK keyval to the canonical platform-independent key code
/// (spec/EVENTS.md §Keyboard). Printable ASCII maps to its uppercase code point.
fn gdk_key_code(keyval: u32) -> Option<u16> {
    use gtk::gdk::ffi;
    let code = match keyval {
        v if v == ffi::GDK_KEY_BackSpace as u32 => key::BACKSPACE,
        v if v == ffi::GDK_KEY_Tab as u32 => key::TAB,
        v if v == ffi::GDK_KEY_Return as u32 || v == ffi::GDK_KEY_KP_Enter as u32 => key::ENTER,
        v if v == ffi::GDK_KEY_Escape as u32 => key::ESCAPE,
        v if v == ffi::GDK_KEY_space as u32 => key::SPACE,
        v if v == ffi::GDK_KEY_Page_Up as u32 => key::PAGE_UP,
        v if v == ffi::GDK_KEY_Page_Down as u32 => key::PAGE_DOWN,
        v if v == ffi::GDK_KEY_End as u32 => key::END,
        v if v == ffi::GDK_KEY_Home as u32 => key::HOME,
        v if v == ffi::GDK_KEY_Left as u32 => key::ARROW_LEFT,
        v if v == ffi::GDK_KEY_Up as u32 => key::ARROW_UP,
        v if v == ffi::GDK_KEY_Right as u32 => key::ARROW_RIGHT,
        v if v == ffi::GDK_KEY_Down as u32 => key::ARROW_DOWN,
        v if v == ffi::GDK_KEY_Delete as u32 => key::DELETE,
        0x20..=0x7e => (keyval as u8).to_ascii_uppercase() as u16,
        _ => return None,
    };
    Some(code)
}

/// Modifier bitmask per spec/EVENTS.md §Keyboard (Shift=1, Control=2, Alt=4,
/// Meta/Super=8).
fn gdk_modifiers(state: gtk::gdk::ModifierType) -> u8 {
    let mut mask = 0u8;
    if state.contains(gtk::gdk::ModifierType::SHIFT_MASK) {
        mask |= 0x01;
    }
    if state.contains(gtk::gdk::ModifierType::CONTROL_MASK) {
        mask |= 0x02;
    }
    if state.contains(gtk::gdk::ModifierType::ALT_MASK) {
        mask |= 0x04;
    }
    if state.contains(gtk::gdk::ModifierType::SUPER_MASK)
        || state.contains(gtk::gdk::ModifierType::META_MASK)
    {
        mask |= 0x08;
    }
    mask
}

/// Navigation keys the focused listener owns; Tab keeps native traversal
/// (spec/EVENTS.md §Keyboard).
fn consumes_key(code: u16) -> bool {
    matches!(
        code,
        key::ARROW_LEFT | key::ARROW_UP | key::ARROW_RIGHT | key::ARROW_DOWN | key::ENTER | key::SPACE
    )
}

fn attach_focus_controller(
    widget: &gtk::Widget,
    id: u32,
    sink: Rc<RefCell<dyn FnMut(Event)>>,
) {
    let focus = EventControllerFocus::new();
    let s = sink.clone();
    focus.connect_enter(move |_| {
        s.borrow_mut()(Event::FocusChanged { target: id, focused: true });
    });
    let s = sink.clone();
    focus.connect_leave(move |_| {
        s.borrow_mut()(Event::FocusChanged { target: id, focused: false });
    });
    widget.add_controller(focus);
}

fn attach_key_events(
    widget: &gtk::Widget,
    id: u32,
    sink: Rc<RefCell<dyn FnMut(Event)>>,
    down: bool,
    up: bool,
) {
    let key = EventControllerKey::new();
    key.set_propagation_phase(PropagationPhase::Bubble);
    let pressed = Rc::new(RefCell::new(HashSet::<u32>::new()));
    let s = sink.clone();
    let p = pressed.clone();
    key.connect_key_pressed(move |_, keyval, _code, state| {
        let raw = keyval.into_glib();
        let Some(code) = gdk_key_code(raw) else {
            return glib::Propagation::Proceed;
        };
        let repeat = if p.borrow().contains(&raw) {
            true
        } else {
            p.borrow_mut().insert(raw);
            false
        };
        if down {
            s.borrow_mut()(Event::KeyDown {
                target: id,
                key_code: code,
                modifiers: gdk_modifiers(state),
                repeat,
            });
        }
        if consumes_key(code) {
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    let s = sink;
    let p = pressed;
    key.connect_key_released(move |_, keyval, _code, state| {
        let raw = keyval.into_glib();
        p.borrow_mut().remove(&raw);
        if !up {
            return;
        }
        let Some(code) = gdk_key_code(raw) else {
            return;
        };
        s.borrow_mut()(Event::KeyUp {
            target: id,
            key_code: code,
            modifiers: gdk_modifiers(state),
        });
    });
    widget.add_controller(key);
}

/// Per-`VIEW_THAT_FITS` slot state: thresholds, candidate widgets, and the last
/// reported fit index (a report is sent once after the first measure, then only
/// on a band crossing).
#[derive(Default)]
struct FitState {
    thresholds: Vec<f32>,
    children: Vec<gtk::Widget>,
    last: Option<usize>,
    sink: Option<Rc<RefCell<dyn FnMut(Event)>>>,
}

/// Evaluate a fit slot's allocated width and update visibility / `FIT_CHANGED`.
fn evaluate_fit(target: u32, widget: &gtk::Widget, state: &Rc<RefCell<FitState>>) {
    let width = widget.width() as f32;
    let (index, children, sink, previous) = {
        let st = state.borrow();
        if st.children.is_empty() {
            return;
        }
        // Before the first measure the fallback candidate (index 0) is the
        // spec'd default; still hide the other snapshot candidates immediately.
        let index = if width > 0.0 {
            pathland_core::fit::fit_index(&st.thresholds, width).min(st.children.len() - 1)
        } else {
            0
        };
        (index, st.children.clone(), st.sink.clone(), st.last)
    };
    let measurable = width > 0.0;
    // Exactly one candidate is visible; a live form has just the app-selected
    // child, a full snapshot has every candidate in FIT_QUERY order.
    if children.len() > 1 {
        for (i, child) in children.iter().enumerate() {
            child.set_visible(i == index);
        }
    } else {
        children[0].set_visible(true);
    }
    if !measurable || previous == Some(index) {
        return;
    }
    {
        let mut st = state.borrow_mut();
        if st.last == Some(index) {
            return;
        }
        st.last = Some(index);
    }
    if let Some(sink) = sink {
        sink.borrow_mut()(Event::FitChanged {
            target,
            index: index as f32,
        });
    }
}

/// The GTK4 renderer: a retained `id → gtk::Widget` map kept in sync with the
/// opcode stream, applying deltas incrementally.
pub struct GtkRenderer {
    tree: RenderTree,
    widgets: HashMap<u32, gtk::Widget>,
    /// node id → listener bitmask already attached (idempotency guard so delta
    /// frames don't double-attach controllers).
    attached_listeners: HashMap<u32, u32>,
    /// node id → composite-body box (Composite Override Mode): the container
    /// that holds a control's custom child tree.
    composite_boxes: HashMap<u32, gtk::Widget>,
    /// Set once before the first render so buttons can report clicks.
    event_sink: Option<Rc<RefCell<dyn FnMut(Event)>>>,
    /// A widget's style context captured at first build, used to enrich the
    /// design-token defaults with GTK-native theme colors (`None` headless).
    native_ctx: Option<gtk::StyleContext>,
    /// `AdwNavigationView` handles for navigation slots (a container carrying
    /// the `ROUTE` property), keyed by slot node id.
    nav_views: HashMap<u32, NavigationView>,
    /// Per-navigation-slot page stack mirror (shared with the `popped`
    /// handler), keyed by slot node id. The native `AdwNavigationView` is the
    /// renderer's rendered-output cache of the app's back-stack; this vec is
    /// the adapter's depth bookkeeping (the widget's own page stack is not
    /// directly countable).
    nav_pages: HashMap<u32, Rc<RefCell<Vec<libadwaita::NavigationPage>>>>,
    /// Per-navigation-slot "reconciling" flag: while the renderer pops pages
    /// itself (a route change it already applied), the `popped` signal must not
    /// be re-emitted as a back request — the app already knows it navigated.
    nav_reconciling: HashMap<u32, Rc<Cell<bool>>>,
    /// Per-**controller** native media streams (`MEDIA_CONTROLLER` nodes), the
    /// rendered output for app-driven playback. Playback is driven by the
    /// controller's transport properties; media events report back through the
    /// event sink (spec/MEDIA.md). A `VIDEO` surface renders the output but never
    /// owns the stream.
    media_players: HashMap<u32, MediaPlayer>,
    /// Per-node cache of the last applied fixed-size image content, so steady-
    /// state frames don't re-decode: (source, box width, box height, content mode).
    image_cache: HashMap<u32, (String, i32, i32, u32)>,
    /// Node ids with an **in-flight user value interaction** (a slider being
    /// dragged): inbound `VALUE` updates are suppressed for these (spec
    /// EVENTS.md "In-flight interaction (MUST)").
    drag_state: Rc<RefCell<HashSet<u32>>>,
    /// Node ids whose in-flight session controllers (drag gesture / focus) are
    /// already attached (idempotency guard).
    attached_sessions: HashSet<u32>,
    /// Windowed lazy stacks: synthetic leading/trailing spacer widgets.
    lazy_spacers: HashMap<u32, Vec<gtk::Widget>>,
    /// Windowed lazy stacks: shared visible-range metadata.
    lazy_info: HashMap<u32, Rc<RefCell<LazyInfo>>>,
    /// Windowed lazy grids: the inner GtkGrid inside the virtual-extent wrapper.
    lazy_grids: HashMap<u32, gtk::Grid>,
    /// Windowed lazy stacks whose range handler is attached.
    lazy_attached: HashSet<u32>,
    /// `VIEW_THAT_FITS` slot state (thresholds, candidates, last report).
    fit_states: HashMap<u32, Rc<RefCell<FitState>>>,
    /// Fit slots with a frame-clock tick callback attached.
    fit_attached: HashSet<u32>,
}

impl Default for GtkRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl GtkRenderer {
    /// Create an empty renderer. Call [`GtkRenderer::apply_frame`] per frame.
    pub fn new() -> Self {
        Self {
            tree: RenderTree::default(),
            widgets: HashMap::new(),
            attached_listeners: HashMap::new(),
            composite_boxes: HashMap::new(),
            event_sink: None,
            native_ctx: None,
            nav_views: HashMap::new(),
            nav_pages: HashMap::new(),
            nav_reconciling: HashMap::new(),
            media_players: HashMap::new(),
            image_cache: HashMap::new(),
            drag_state: Rc::new(RefCell::new(HashSet::new())),
            attached_sessions: HashSet::new(),
            lazy_spacers: HashMap::new(),
            lazy_info: HashMap::new(),
            lazy_grids: HashMap::new(),
            lazy_attached: HashSet::new(),
            fit_states: HashMap::new(),
            fit_attached: HashSet::new(),
        }
    }

    /// Set the event sink (called when a native widget reports an input).
    pub fn set_event_sink(&mut self, sink: Rc<RefCell<dyn FnMut(Event)>>) {
        self.event_sink = Some(sink);
    }

    /// The effective color scheme the renderer resolved from the platform.
    pub fn scheme(&self) -> Scheme {
        self.tree.scheme()
    }

    /// The decoded window/surface presentation metadata
    /// (`META::SET_WINDOW_METADATA`): the host maps title/description onto the
    /// GTK window chrome.
    pub fn window_metadata(&self) -> &pathland_core::WindowMeta {
        self.tree.window()
    }

    /// Set the effective color scheme (renderer-derived, never carried by the
    /// protocol) and re-resolve every design token — native defaults for the
    /// new scheme are re-enriched from the GTK theme when a widget exists, then
    /// all token-referencing properties re-resolve and the widget tree re-applies.
    pub fn set_scheme(&mut self, scheme: Scheme) {
        self.enrich_native_defaults();
        self.tree.set_scheme(scheme);
        self.sync();
    }

    /// One-time best-effort: replace Tier-1 default tokens the current GTK
    /// theme can resolve (`@theme_*` named colors) with native colors, using
    /// the first widget's style context. Headless → concrete fallbacks remain.
    fn enrich_native_defaults(&mut self) {
        if let Some(ctx) = self.native_ctx.as_ref() {
            let scheme = self.tree.scheme();
            let (base, dark) = tokens::enrich_defaults(
                &|name| tokens::lookup_color(ctx, name),
                scheme,
            );
            self.tree.set_defaults(base, dark);
        }
    }

    /// Apply one frame of opcode deltas and reconcile the GTK widget tree.
    ///
    /// Unchanged widgets are preserved (no full rebuild); only nodes the frame
    /// touched get their native widget created, updated, or removed.
    pub fn apply_frame(&mut self, frame: &Frame<'_>) {
        let mut focus: Option<(u32, bool)> = None;
        let mut scrolls: Vec<(u32, u32, u32)> = Vec::new();
        for op in frame.opcodes() {
            if op.category() != category::META {
                continue;
            }
            match op.command() {
                meta::SET_FOCUS => focus = Some((op.a(), op.b() != 0)),
                meta::SCROLL_TO_ITEM => scrolls.push((op.a(), op.b(), op.c())),
                _ => {}
            }
        }
        self.tree.apply_frame(frame);
        self.sync();
        if let Some((target, focused)) = focus {
            self.apply_focus(target, focused);
        }
        for (target, index, alignment) in scrolls {
            self.scroll_to_item(target, index, alignment);
        }
    }

    /// Apply `META::SET_FOCUS` after the frame's tree/property deltas and lazy
    /// sync. Focus is renderer state; the target must be focusable first.
    fn apply_focus(&mut self, target: u32, focused: bool) {
        if focused {
            if let Some(widget) = self.widgets.get(&target) {
                widget.set_focusable(true);
                widget.grab_focus();
            }
            return;
        }
        if target == 0 {
            if let Some(root) = self.root_widget() {
                if let Some(window) = root
                    .ancestor(gtk::Window::static_type())
                    .and_then(|w| w.downcast::<gtk::Window>().ok())
                {
                    gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
                }
            }
            return;
        }
        if let Some(widget) = self.widgets.get(&target).cloned() {
            if widget.has_focus() {
                if let Some(window) = widget
                    .ancestor(gtk::Window::static_type())
                    .and_then(|w| w.downcast::<gtk::Window>().ok())
                {
                    gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
                }
            }
        }
    }

    /// Reveal a lazy item by scrolling its nearest viewport (`META::SCROLL_TO_ITEM`).
    /// GTK allocation runs after this frame; defer the adjustment write one
    /// main-loop turn so spacers/allocations are current.
    fn scroll_to_item(&mut self, target: u32, index: u32, alignment: u32) {
        let Some(info) = self.lazy_info.get(&target).cloned() else {
            return;
        };
        let Some(widget) = self.widgets.get(&target).cloned() else {
            return;
        };
        let Some(sw) = widget
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|w| w.downcast::<gtk::ScrolledWindow>().ok())
        else {
            return;
        };
        let tracks = self
            .tree
            .node(target)
            .map(|node| {
                if is_lazy_grid(node) {
                    layout::grid_track(node).unwrap_or(1).max(1)
                } else {
                    1
                }
            })
            .unwrap_or(1);
        let (vertical, item_start, item_extent) = {
            let info = info.borrow();
            let stride = info.extent + info.spacing;
            let (offset, extent) = if tracks > 1 {
                // Lazy-grid wrapper: leading spacer is `first*stride - spacing`,
                // so the first emitted unit starts one spacing before the
                // uniform `unit*stride` origin.
                (
                    (((index / tracks) as f32 * stride) - info.spacing).max(0.0),
                    info.extent,
                )
            } else if !info.extents.is_empty()
                && index >= info.first
                && (index - info.first) < info.extents.len() as u32
            {
                let offset = (index - info.first) as usize;
                let mut cursor = info.first_offset;
                for value in &info.extents[..offset] {
                    cursor += *value + info.spacing;
                }
                (cursor, info.extents[offset])
            } else {
                (index as f32 * stride, info.extent)
            };
            (info.vertical, offset, extent)
        };
        let adj = if vertical { sw.vadjustment() } else { sw.hadjustment() };
        let Some(target_value) = lazy_scroll_target(
            item_start,
            item_extent,
            adj.value() as f32,
            adj.page_size() as f32,
            alignment,
        ) else {
            return;
        };
        let upper = (adj.upper() - adj.page_size()).max(adj.lower());
        let value = f64::from(target_value).clamp(adj.lower(), upper);
        let _ = glib::idle_add_local(move || {
            adj.set_value(value);
            glib::ControlFlow::Break
        });
    }

    /// The root widget (the native element for the tree root).
    pub fn root_widget(&self) -> Option<gtk::Widget> {
        self.tree
            .root()
            .and_then(|n| self.widgets.get(&n.id).cloned())
    }

    /// Reconcile the GTK widget tree against the current `RenderTree`.
    fn sync(&mut self) {
        // 1. Drop widgets for nodes that no longer exist.
        let live: std::collections::HashSet<u32> = self.tree.nodes.keys().copied().collect();
        let stale: Vec<u32> = self
            .widgets
            .keys()
            .copied()
            .filter(|id| !live.contains(id))
            .collect();
        for id in stale {
            self.widgets.remove(&id);
            self.attached_listeners.remove(&id);
            self.composite_boxes.remove(&id);
            self.nav_views.remove(&id);
            self.nav_pages.remove(&id);
            self.nav_reconciling.remove(&id);
            if let Some(player) = self.media_players.remove(&id) {
                player.teardown();
            }
            self.image_cache.remove(&id);
            self.lazy_spacers.remove(&id);
            self.lazy_info.remove(&id);
            self.lazy_grids.remove(&id);
            self.lazy_attached.remove(&id);
            self.fit_states.remove(&id);
            self.fit_attached.remove(&id);
        }

        // Media players are keyed by **controller** id, and a controller has no
        // widget — so its teardown is driven by the tree, not the widget map.
        // A controller that is no longer live releases its playback.
        let stale_media: Vec<u32> = self
            .media_players
            .keys()
            .copied()
            .filter(|id| !live.contains(id))
            .collect();
        for id in stale_media {
            if let Some(player) = self.media_players.remove(&id) {
                player.teardown();
            }
        }

        // 2. Pre-order walk: get-or-create widgets, update text/style, and
        //    reconcile each stack's child list/order.
        if let Some(root_id) = self.tree.root().map(|n| n.id) {
            self.sync_node(root_id);
        }

        // 3. Drive every media controller's playback. Controllers are
        //    layout-transparent (no widget), so the widget walk above never
        //    reaches them; playback identity is the controller id (spec/MEDIA.md).
        let controllers: Vec<u32> = self
            .tree
            .nodes
            .values()
            .filter(|n| is_media_controller(n))
            .map(|n| n.id)
            .collect();
        for id in controllers {
            if let Some(node) = self.tree.node(id).cloned() {
                self.sync_media(id, &node);
            }
        }
    }

    fn sync_node(&mut self, id: u32) {
        let Some(node) = self.tree.node(id).cloned() else {
            return;
        };

        // A media controller is layout-transparent (no widget): the widget walk
        // skips it. Its playback is driven by `apply_frame` (spec/MEDIA.md).
        if is_media_controller(&node) {
            return;
        }

        let widget = self.get_or_create(id, &node);
        // The first get_or_create may have just enriched the token defaults
        // with GTK theme colors; re-read the node so the values applied now
        // are the native-resolved ones, not the pre-enrichment fallbacks.
        let node = self.tree.node(id).cloned().unwrap_or(node);
        self.update(widget, &node);

        // Recurse into children (build them first so they exist to attach).
        // Layout-transparent children (a `MEDIA_CONTROLLER`) are not slots: they
        // are excluded from the parent's child list and contribute no spacing.
        let children: Vec<u32> = node
            .children
            .iter()
            .copied()
            .filter(|child| {
                self.tree
                    .node(*child)
                    .is_some_and(|n| widget_kind(n.component_type) != WidgetKind::Invisible)
            })
            .collect();
        for child in &children {
            self.sync_node(*child);
        }

        // Containers: reconcile the native children (order/content/positions)
        // against the tree.
        if is_container(node.component_type) {
            self.sync_container(id, &children, &node);
        } else if is_composite(&node) {
            self.sync_composite_children(id, &children);
        }
    }

    /// Composite Override Mode: attach a control's custom child tree as a box
    /// wrapped by the control's native shell (the widget itself).
    ///
    /// Composite bodies attach to button-like controls (`GtkButton` and
    /// subclasses — `ToggleButton`, `CheckButton`, `MenuButton`); other controls
    /// ignore children.
    ///
    /// The body box's orientation follows the HTML renderer's composite layout:
    /// a `BUTTON` body is a **horizontal row** (`.pathland-button` is
    /// `display:inline-flex; align-items:center`), while `TOGGLE`/`MENU` bodies
    /// stay **vertical** (HTML wraps those as block/inline-block).
    fn sync_composite_children(&mut self, parent_id: u32, children: &[u32]) {
        let Some(parent) = self.widgets.get(&parent_id).cloned() else {
            return;
        };
        let Ok(btn) = parent.clone().downcast::<gtk::Button>() else {
            return;
        };
        let horizontal = self
            .tree
            .node(parent_id)
            .is_some_and(|n| composite_horizontal(n.component_type));
        // The body's SPACING comes from the control node itself: a composite
        // control whose label flattened a stack (e.g. `Button.of(HStack, …)`)
        // carries that stack's `SPACING` on the button node, and the button's
        // body box must reproduce the gap (HTML emits `gap` on the `<button>`).
        // Re-applied on every reconcile so a `SPACING` delta takes effect.
        let spacing = self
            .tree
            .node(parent_id)
            .map(layout::spacing)
            .unwrap_or(0);
        // The button's own main/cross-axis alignment is governed by its parent
        // stack's per-child rule in `sync_stack_children` (LAYOUT.md: a
        // composite control hugs on the main axis unless it is `FILL`-sized).
        let box_widget: gtk::Widget = if let Some(bx) = self.composite_boxes.get(&parent_id).cloned() {
            bx
        } else {
            let bx = GtkBox::new(
                if horizontal {
                    gtk::Orientation::Horizontal
                } else {
                    gtk::Orientation::Vertical
                },
                spacing,
            );
            btn.set_child(Some(&bx));
            let bxw: gtk::Widget = bx.upcast();
            self.composite_boxes.insert(parent_id, bxw.clone());
            bxw
        };
        if let Ok(bx) = box_widget.clone().downcast::<GtkBox>() {
            bx.set_spacing(spacing);
        }
        // A horizontal (BUTTON) body centers its children on the cross axis,
        // matching the HTML button's `align-items:center`.
        if horizontal {
            for child_id in children {
                if let Some(w) = self.widgets.get(child_id) {
                    w.set_valign(Align::Center);
                }
            }
        }
        self.reconcile_box_children(&box_widget, children);
    }

    fn get_or_create(&mut self, id: u32, node: &HostNode) -> gtk::Widget {
        if let Some(w) = self.widgets.get(&id) {
            return w.clone();
        }
        let widget = build_widget(node);
        if is_lazy_grid(node) {
            if let Some(grid) = widget
                .downcast_ref::<GtkBox>()
                .and_then(|bx| bx.first_child())
                .and_then(|w| w.downcast::<gtk::Grid>().ok())
            {
                self.lazy_grids.insert(id, grid);
            }
        }
        // Register a navigation slot's `AdwNavigationView` so page reconcile
        // (`sync_navigation_children`) can push/pop on it.
        if is_nav_slot(node) {
            if let Ok(nav) = widget.clone().downcast::<NavigationView>() {
                self.nav_views.insert(id, nav);
            }
        }
        // Capture a style context once the first native widget exists so the
        // design-token defaults can be enriched with GTK theme colors.
        if self.native_ctx.is_none() {
            self.native_ctx = Some(widget.style_context());
            self.enrich_native_defaults();
        }
        self.widgets.insert(id, widget.clone());
        widget
    }

    /// Apply the current text/style/layout to an existing widget (idempotent).
    fn update(&mut self, widget: gtk::Widget, node: &HostNode) {
        // Padding is styling (a DSL modifier): apply it to any widget as margins.
        apply_padding(&widget, node);
        apply_style(&widget, node);

        // Attach (or reconcile) native input recognition for the node's event
        // listeners. Buttons listen to pointer down/move/up by default; any
        // node can request more via the `EVENT_LISTENERS` property.
        let mask = desired_listeners(node);
        if mask & listener::FOCUS != 0 {
            // Containers/labels are not focusable by default; a FOCUS listener
            // makes the row a native tab stop (spec/EVENTS.md §Keyboard).
            widget.set_focusable(true);
        }
        self.attach_listeners(node.id, &widget, mask);
        // Value/text events: value-bearing controls report by component type,
        // gated by the transport-aware event guards (a `BINDING_ID`).
        self.attach_control_events(node.id, &widget, node);
        // In-flight interaction session controllers (drag suppression + focus/
        // editing boundaries, spec EVENTS.md "In-flight interaction").
        self.attach_drag_sessions(node.id, &widget, node);

        match widget_kind(node.component_type) {
            WidgetKind::Stack => {
                if let Ok(bx) = widget.downcast::<GtkBox>() {
                    if let Some(l) = layout::stack_layout(node) {
                        bx.set_spacing(l.spacing);
                    }
                }
            }
            WidgetKind::Text => {
                if let Ok(label) = widget.downcast::<Label>() {
                    label.set_text(node.text.as_deref().unwrap_or(""));
                    apply_text_style(&label, node);
                }
            }
            WidgetKind::Button => {
                if let Ok(btn) = widget.downcast::<Button>() {
                    if !is_composite(node) {
                        btn.set_label(node.text.as_deref().unwrap_or(""));
                    }
                }
            }
            WidgetKind::Picker => {
                if let Ok(dd) = widget.downcast::<gtk::DropDown>() {
                    let options: Vec<String> = node
                        .children
                        .iter()
                        .filter_map(|c| self.tree.node(*c).and_then(|n| n.text.clone()))
                        .collect();
                    let strings: Vec<&str> = options.iter().map(String::as_str).collect();
                    dd.set_model(Some(&gtk::StringList::new(&strings)));
                    dd.set_selected(node.u32_property(property_id::SELECTION, 0));
                }
            }
            WidgetKind::Image => {
                if let Ok(pic) = widget.downcast::<gtk::Picture>() {
                    if let Some(src) = node.string_property(property_id::IMAGE_SOURCE) {
                        self.apply_image(node, &pic, src);
                    }
                }
            }
            WidgetKind::Icon => {
                if let Ok(img) = widget.downcast::<gtk::Image>() {
                    self.apply_icon(node, &img);
                }
            }
            WidgetKind::Media => {}
            WidgetKind::Toggle => {
                let active = node.checked();
                if let Ok(sw) = widget.clone().downcast::<gtk::Switch>() {
                    sw.set_active(active);
                } else if let Ok(tb) = widget.clone().downcast::<gtk::ToggleButton>() {
                    tb.set_active(active);
                }
            }
            WidgetKind::Slider => {
                if let Ok(scale) = widget.downcast::<gtk::Scale>() {
                    let min = f64::from(node.f32_property(property_id::MIN_VALUE, 0.0));
                    let max = f64::from(node.f32_property(property_id::MAX_VALUE, 1.0));
                    let step = f64::from(node.f32_property(property_id::STEP_VALUE, 0.0));
                    let value = f64::from(node.f32_property(property_id::VALUE, 0.0));
                    scale.set_range(min, max);
                    if step > 0.0 {
                        scale.set_increments(step, step * 10.0);
                    }
                    // In-flight interaction (spec EVENTS.md): while the user is
                    // dragging this slider, the drag position is authoritative —
                    // a server echo of VALUE must not fight the pointer (flicker).
                    if should_apply_value(self.drag_state.borrow().contains(&node.id)) {
                        scale.set_value(value);
                    }
                }
            }
            WidgetKind::TextField => {
                if let Ok(entry) = widget.downcast::<gtk::Entry>() {
                    entry.set_text(node.text.as_deref().unwrap_or(""));
entry.set_placeholder_text(Some(node.string_property(property_id::PROMPT).unwrap_or("")));
                    entry.set_visibility(node.f32_property(property_id::IS_SECURE, 0.0) == 0.0);
                }
            }
            WidgetKind::TextEditor => {
                if let Ok(view) = widget.downcast::<gtk::TextView>() {
                    let buf = view.buffer();
                    if buf.text(&buf.start_iter(), &buf.end_iter(), false).as_str()
                        != node.text.as_deref().unwrap_or("")
                    {
                        buf.set_text(node.text.as_deref().unwrap_or(""));
                    }
                }
            }
            WidgetKind::ProgressView => {
                if let Ok(bar) = widget.downcast::<gtk::ProgressBar>() {
                    let value = node.f32_property(property_id::PROGRESS, 0.0);
                    let max = node.f32_property(property_id::MAX_VALUE, 1.0);
                    bar.set_fraction(if max > 0.0 { f64::from(value / max) } else { 0.0 });
                }
            }
            WidgetKind::Gauge => {
                if let Ok(level) = widget.downcast::<gtk::LevelBar>() {
                    level.set_min_value(f64::from(node.f32_property(property_id::MIN_VALUE, 0.0)));
                    level.set_max_value(f64::from(node.f32_property(property_id::MAX_VALUE, 1.0)));
                    level.set_value(f64::from(node.f32_property(property_id::VALUE, 0.0)));
                }
            }
            WidgetKind::Stepper => {
                if let Ok(spin) = widget.downcast::<gtk::SpinButton>() {
                    let min = f64::from(node.f32_property(property_id::MIN_VALUE, 0.0));
                    let max = f64::from(node.f32_property(property_id::MAX_VALUE, 100.0));
                    let step = f64::from(node.f32_property(property_id::STEP_VALUE, 1.0));
                    let adj = spin.adjustment();
                    adj.set_lower(min);
                    adj.set_upper(max);
                    adj.set_step_increment(step);
                    spin.set_value(f64::from(node.f32_property(property_id::VALUE, 0.0)));
                }
            }
            WidgetKind::ColorPicker => {
                if let Ok(btn) = widget.downcast::<gtk::ColorButton>() {
                    btn.set_rgba(&color_rgba(node.u32_property(property_id::COLOR_VALUE, 0xFF00_0000)));
                }
            }
            _ => {}
        }
    }

    /// Attach value/text-event emission for value-bearing controls, gated by
    /// the transport-aware event guards: a control reports `VALUE_CHANGED` /
    /// `TEXT_CHANGED` only when it carries a `BINDING_ID`.
    fn attach_control_events(&mut self, id: u32, widget: &gtk::Widget, node: &HostNode) {
        let binding = node.properties.get(&property_id::BINDING_ID).copied();
        if binding.is_none() {
            return;
        }
        let Some(sink) = self.event_sink.clone() else {
            return;
        };
        match widget_kind(node.component_type) {
            WidgetKind::Toggle => {
                if let Ok(sw) = widget.clone().downcast::<gtk::Switch>() {
                    sw.connect_active_notify(move |sw| {
                        sink.borrow_mut()(Event::ValueChanged {
                            target: id,
                            value: if sw.is_active() { 1.0 } else { 0.0 },
                        });
                    });
                } else if let Ok(tb) = widget.clone().downcast::<gtk::ToggleButton>() {
                    tb.connect_toggled(move |tb| {
                        sink.borrow_mut()(Event::ValueChanged {
                            target: id,
                            value: if tb.is_active() { 1.0 } else { 0.0 },
                        });
                    });
                }
            }
            WidgetKind::Slider => {
                if let Ok(scale) = widget.clone().downcast::<gtk::Scale>() {
                    scale.connect_value_changed(move |scale| {
                        sink.borrow_mut()(Event::ValueChanged {
                            target: id,
                            value: scale.value() as f32,
                        });
                    });
                }
            }
            WidgetKind::TextField => {
                if let Ok(entry) = widget.clone().downcast::<gtk::Entry>() {
                    entry.connect_changed(move |entry| {
                        sink.borrow_mut()(Event::TextChanged {
                            target: id,
                            value: entry.text().to_string(),
                        });
                    });
                }
            }
            WidgetKind::Picker => {
                if let Ok(dd) = widget.clone().downcast::<gtk::DropDown>() {
                    dd.connect_selected_notify(move |dd| {
                        sink.borrow_mut()(Event::ValueChanged {
                            target: id,
                            value: dd.selected() as f32,
                        });
                    });
                }
            }
            _ => {}
        }
    }

    /// Attach a node's **in-flight interaction session** controllers (spec
    /// EVENTS.md "In-flight interaction (MUST)"):
    ///
    /// - a capture-phase press/release on a value control marks the drag
    ///   session (suppressing inbound `VALUE` until release), and reports
    ///   `EDITING_CHANGED` (0x09) boundaries when the node listens for it;
    /// - `EventControllerFocus` on the widget reports `FOCUS_CHANGED` (0x08)
    ///   boundaries when the node listens for it — the app-side escape hatch to
    ///   suppress echoes of any derived state during a session.
    fn attach_drag_sessions(&mut self, id: u32, widget: &gtk::Widget, node: &HostNode) {
        if !self.attached_sessions.insert(id) {
            return;
        }
        let listeners = node.u32_property(property_id::EVENT_LISTENERS, 0);
        let want_editing = listeners & listener::EDITING != 0;
        let drag_state = self.drag_state.clone();
        let sink = self.event_sink.clone();

        match widget_kind(node.component_type) {
            WidgetKind::Slider => {
                let gesture = GestureClick::new();
                gesture.set_propagation_phase(PropagationPhase::Capture);
                let gs = drag_state.clone();
                gesture.connect_pressed(move |_, _, _, _| {
                    gs.borrow_mut().insert(id);
                });
                let gs = drag_state.clone();
                gesture.connect_released(move |_, _, _, _| {
                    gs.borrow_mut().remove(&id);
                });
if want_editing {
            if let Some(sink) = sink.clone() {
                let s = sink.clone();
                gesture.connect_pressed(move |_, _, _, _| {
                    s.borrow_mut()(Event::EditingChanged { target: id, editing: true });
                });
                let s = sink.clone();
                gesture.connect_released(move |_, _, _, _| {
                    s.borrow_mut()(Event::EditingChanged { target: id, editing: false });
                });
            }
            // Settle-based drag-end fallback: a `GtkScale`'s own drag gesture can
            // consume the button release, so `GestureClick::released` may not fire
            // and the session would never end (the app's seek-on-release would never
            // commit). Each user value-change during the session (programmatic VALUE
            // is suppressed in-flight) re-arms a ~DRAG_SETTLE_MS timer; when the drag
            // settles the timer ends the session and reports EDITING_CHANGED(false).
            if let Ok(scale) = widget.clone().downcast::<gtk::Scale>() {
                let settle = Rc::new(RefCell::new(None::<glib::SourceId>));
                let sdrag = drag_state.clone();
                let ssink = sink.clone();
                scale.connect_value_changed(move |_| {
                    if sdrag.borrow().contains(&id) {
                        if let Some(src) = settle.borrow_mut().take() {
                            src.remove();
                        }
                        let s2 = settle.clone();
                        let d2 = sdrag.clone();
                        let k2 = ssink.clone();
                        let src = glib::timeout_add_local(
                            Duration::from_millis(DRAG_SETTLE_MS),
                            move || {
                                if d2.borrow().contains(&id) {
                                    d2.borrow_mut().remove(&id);
                                    if let Some(k) = k2.clone() {
                                        k.borrow_mut()(Event::EditingChanged {
                                            target: id,
                                            editing: false,
                                        });
                                    }
                                }
                                *s2.borrow_mut() = None;
                                glib::ControlFlow::Break
                            },
                        );
                        *settle.borrow_mut() = Some(src);
                    }
                });
            }
        }
        widget.add_controller(gesture);
            }
            _ => {}
        }

    }

    /// Drive a media **controller**'s native stream from its control properties
    /// (the app-driven media contract, spec/MEDIA.md + spec/EVENTS.md Media):
    /// source, playback state, position (seek, echo-guarded), volume, mute, loop,
    /// and rate. Playback identity is the controller id, so a `VIDEO` surface
    /// appearing/disappearing never restarts the stream.
    fn sync_media(&mut self, id: u32, node: &HostNode) {
        let Some(source) = node.string_property(property_id::MEDIA_SOURCE) else {
            // A controller with no source: nothing to play; drop any stream.
            if let Some(player) = self.media_players.remove(&id) {
                player.teardown();
            }
            return;
        };
        let resolved = resolve_asset(source);
        let player = match self.media_players.get_mut(&id) {
            Some(player) if player.source == resolved => player,
            _ => {
                if let Some(old) = self.media_players.remove(&id) {
                    old.teardown();
                }
                let Some(player) = self.create_media_player(id, resolved.clone()) else {
                    // GStreamer unavailable: nothing to play for this controller.
                    return;
                };
                self.media_players.insert(id, player);
                self.media_players.get_mut(&id).expect("just inserted")
            }
        };

        // Playback state: the controller's current value (a source change re-emits
        // only MEDIA_SOURCE, so the retained PLAYBACK_STATE is authoritative — a
        // skip while playing therefore resumes automatically). Sent to the worker,
        // which applies the state change off the GTK main thread.
        let playing = node.u32_property(property_id::PLAYBACK_STATE, 0) != 0;
        let _ = player.ctrl.send(MediaControl::Play(playing));

        // Seek — only on a CHANGE (mirrors the web client, which acts on
        // `MEDIA_POSITION` deltas): the app's command signal stays fixed during
        // playback, so re-reading the retained value on every reconcile must not
        // re-seek to the stale target as the stream advances (the skip-back bug).
        // A changed target is DEBOUNCED: it is coalesced by a short main-context
        // timer and handed to the worker as a single seek, so a drag flooding
        // `MEDIA_POSITION` (or any continuous-seek app) never blocks the UI in
        // GStreamer's FLUSH seek — that seek runs on the worker thread — and the
        // last target wins. The echo guard (should_seek against the last
        // REPORTED position) still suppresses a write matching the renderer's own
        // report (per-second jitter).
        let target = f64::from(node.f32_property(property_id::MEDIA_POSITION, 0.0));
        if seek_target_changed(player.last_seek.get(), target) {
            player.last_seek.set(Some(target as f32));
            if should_seek(player.last_reported.get() as f64, target) {
                player.pending_seek.replace(Some(target as f32));
                player.arm_seek();
            }
        }

        let volume = node.f32_property(property_id::MEDIA_VOLUME, 1.0);
        let _ = player
            .ctrl
            .send(MediaControl::Volume(volume.clamp(0.0, 1.0)));

        // Transport extras (spec/MEDIA.md): mute, loop, rate.
        let muted = node.u32_property(property_id::MEDIA_MUTED, 0) != 0;
        let looping = node.u32_property(property_id::MEDIA_LOOP, 0) != 0;
        let rate = node.f32_property(property_id::MEDIA_RATE, 1.0);
        let _ = player.ctrl.send(MediaControl::Muted(muted));
        let _ = player.ctrl.send(MediaControl::Loop(looping));
        let _ = player.ctrl.send(MediaControl::Rate(rate));
    }

    /// Create a media player for a node: a GStreamer `playbin` pipeline driven by
/// the node's control properties. All GStreamer work — state changes, seeks,
/// position queries, and the bus drain for `EOS` (`MEDIA_ENDED`) / errors —
/// runs on a dedicated worker thread, so the GTK main thread never makes a
/// blocking GStreamer call (the "UI freezes some time into a song" class of
/// bug). The worker reports raw stream positions and lifecycle events over a
/// channel; a main-thread timer applies the echo-guard/suppress logic and
/// delivers `MEDIA_TIME_UPDATED` / `MEDIA_ENDED` / play-state events. Returns
/// `None` when GStreamer is unavailable.
fn create_media_player(&mut self, id: u32, resolved: String) -> Option<MediaPlayer> {
    let (pipeline, playbin) = build_playbin(&resolved)?;
    let suppress_until = Rc::new(Cell::new(0u64));
    let last_reported = Rc::new(Cell::new(0f32));
    let last_seek = Rc::new(Cell::new(None));
    let pending_seek = Rc::new(RefCell::new(None));
    let seek_timer = Rc::new(RefCell::new(None));

    let (ctrl_tx, ctrl_rx) = mpsc::channel::<MediaControl>();
    let (report_tx, report_rx) = mpsc::channel::<MediaReport>();
    let worker = std::thread::Builder::new()
        .name(format!("pathland-media-{id}"))
        .spawn(move || media_worker_loop(pipeline, playbin, ctrl_rx, report_tx))
        .ok()?;

    // Periodic report router (~30 Hz): drains the worker's reports and applies
    // the echo-guard/suppress logic (pure math over the main-thread cells)
    // before the app sees anything. Suppressed briefly after a seek.
    let result_timer = match self.event_sink.clone() {
        Some(sink) => {
            let suppress = suppress_until.clone();
            let last = last_reported.clone();
            let timer = glib::timeout_add_local(Duration::from_millis(33), move || {
                while let Ok(report) = report_rx.try_recv() {
                    match report {
                        MediaReport::Position(seconds) => {
                            if monotonic_ms() >= suppress.get()
                                && should_report_time(last.get(), seconds)
                            {
                                last.set(seconds);
                                sink.borrow_mut()(Event::MediaTimeUpdated {
                                    target: id,
                                    seconds,
                                });
                            }
                        }
                        MediaReport::SeekApplied => {
                            suppress.set(monotonic_ms() + 250);
                        }
                        MediaReport::Duration(seconds) => {
                            sink.borrow_mut()(Event::MediaDurationChanged {
                                target: id,
                                seconds,
                            });
                        }
                        MediaReport::Ended => {
                            sink.borrow_mut()(Event::MediaEnded { target: id });
                        }
                        MediaReport::Error => {
                            sink.borrow_mut()(Event::MediaPlayStateChanged {
                                target: id,
                                playing: false,
                            });
                        }
                    }
                }
                glib::ControlFlow::Continue
            });
            Some(timer)
        }
        None => None,
    };

    Some(MediaPlayer {
        source: resolved,
        last_reported,
        last_seek,
        pending_seek,
        seek_timer,
        ctrl: ctrl_tx,
        result_timer,
        thread: Some(worker),
    })
}

    /// Apply an image node: a fixed `WIDTH`×`HEIGHT` (logical points) scales the
    /// decoded content into that box (Fit = contain/letterbox, Fill = cover/crop,
    /// mirroring the web's `object-fit` and SwiftUI content modes); otherwise the
    /// file is loaded natively and the picture scales itself. The scaled box is
    /// cached per node so steady-state frames don't re-decode.
    fn apply_image(&mut self, node: &HostNode, pic: &gtk::Picture, src: &str) {
        let resolved = resolve_asset(src);
        let mode = node
            .f32_property(property_id::CONTENT_MODE, 0.0)
            .round()
            .max(0.0) as u32;
        let (Some(box_w), Some(box_h)) = (
            fixed_size(node, property_id::WIDTH),
            fixed_size(node, property_id::HEIGHT),
        ) else {
            // No fixed points box: load natively and let the picture fit itself.
            pic.set_filename(Some(&resolved));
            self.image_cache.remove(&node.id);
            return;
        };
        if self.image_cache.get(&node.id) == Some(&(resolved.clone(), box_w, box_h, mode)) {
            return;
        }
        if let Some(boxed) = scale_image_to_box(&resolved, box_w, box_h, mode) {
            pic.set_pixbuf(Some(&boxed));
            self.image_cache.insert(node.id, (resolved, box_w, box_h, mode));
        } else {
            // Decode/scaling failed — fall back to the native loader.
            pic.set_filename(Some(&resolved));
            self.image_cache.remove(&node.id);
        }
    }

    /// Apply a themed `ICON` to a `GtkImage`: the canonical `ICON_NAME` resolves
    /// through this renderer's [`gtk_icon_name`] map to an Adwaita/freedesktop
    /// symbolic icon (a name the theme does not have falls back to
    /// `image-missing`). Size follows `FONT_SIZE` (px); tint follows `COLOR`,
    /// which `style_css` emits as CSS `color` so the symbolic glyph recolors.
    fn apply_icon(&self, node: &HostNode, img: &gtk::Image) {
        const DEFAULT_SIZE: f32 = 16.0;
        let name = node
            .string_property(property_id::ICON_NAME)
            .and_then(gtk_icon_name)
            .unwrap_or_else(gtk_icon_fallback);
        img.set_icon_name(Some(name));
        let px = node.f32_property(property_id::FONT_SIZE, DEFAULT_SIZE).max(0.0) as i32;
        if px > 0 {
            img.set_pixel_size(px);
        }
    }

    /// Attach native input recognition for the listener bits not yet wired for
    /// `id`. Guarded by `attached_listeners` so delta frames don't double-attach.
    fn attach_listeners(&mut self, id: u32, widget: &gtk::Widget, mask: u32) {
        let attached = *self.attached_listeners.get(&id).unwrap_or(&0);
        let new = mask & !attached;
        if new == 0 {
            return;
        }
        if let Some(sink) = &self.event_sink {
            let sink = sink.clone();
            let want_down = new & listener::POINTER_DOWN != 0;
            let want_up = new & listener::POINTER_UP != 0;
            if want_down || want_up {
                attach_pointer_gesture(widget, id, sink.clone(), want_down, want_up);
            }
            if new & listener::POINTER_MOVE != 0 {
                attach_motion(widget, id, sink.clone());
            }
            if new & (listener::SCROLL | listener::WHEEL) != 0 {
                attach_scroll_events(
                    widget,
                    id,
                    sink.clone(),
                    new & listener::SCROLL != 0,
                    new & listener::WHEEL != 0,
                );
            }
            if new & listener::FOCUS != 0 {
                attach_focus_controller(widget, id, sink.clone());
            }
            if new & (listener::KEY_DOWN | listener::KEY_UP) != 0 {
                attach_key_events(
                    widget,
                    id,
                    sink,
                    new & listener::KEY_DOWN != 0,
                    new & listener::KEY_UP != 0,
                );
            }
        }
        self.attached_listeners.insert(id, mask);
    }

    /// Reconcile a container's native children against the tree-ordered child
    /// widgets. Leaf widgets are preserved (never recreated); only the
    /// parent→child links are re-established, so unchanged subtrees stay put.
    fn sync_container(&mut self, parent_id: u32, children: &[u32], node: &HostNode) {
        if is_nav_slot(node) {
            self.sync_navigation_children(parent_id, children, node);
            return;
        }
        match widget_kind(node.component_type) {
            WidgetKind::Stack => self.sync_stack_children(parent_id, children, node),
            WidgetKind::Fit => self.sync_fit_children(parent_id, children, node),
            WidgetKind::Grid => self.sync_grid_children(parent_id, children, node),
            WidgetKind::ScrollView => self.sync_scroll_children(parent_id, children),
            WidgetKind::Overlay => self.sync_overlay_children(parent_id, children, node),
            // A media node's custom style body (its control children) reconciles
            // into the media container box; a leaf media node has none.
            WidgetKind::Media => {
                if let Some(parent) = self.widgets.get(&parent_id).cloned() {
                    self.reconcile_box_children(&parent, children);
                }
            }
            _ => {}
        }
    }

    /// Reconcile a stack's children: apply the LAYOUT.md per-child alignment
    /// rule (main axis: only `FILL`/greedy children stretch, leftover goes to
    /// them; cross axis: only `FILL`/greedy children stretch, everything else
    /// keeps its size and is positioned by the stack's `ALIGNMENT`, default
    /// Leading) and re-append the tree-ordered child widgets.
    ///
    /// The `hexpand`/`vexpand` flags are set from the SAME effective-FILL
    /// decision, so a non-FILL main-axis child is explicitly non-expanding
    /// (`valign=Start`, `vexpand=false`) and can never claim leftover space —
    /// a `GtkBox` otherwise hands it to children left at GTK's default
    /// `Align::Fill`/expand state, which spreads e.g. a library's rows.
    /// Reconcile a `VIEW_THAT_FITS` slot: all candidates are children (a full
    /// snapshot may carry them all); exactly one is visible, selected by the
    /// slot's own allocated width. A frame-clock tick + a post-layout idle
    /// report the derived index (`FIT_CHANGED`) once and on band crossings.
    fn sync_fit_children(&mut self, parent_id: u32, children: &[u32], node: &HostNode) {
        let Some(parent) = self.widgets.get(&parent_id).cloned() else {
            return;
        };
        if !parent.is::<GtkBox>() {
            return;
        }
        self.reconcile_box_children(&parent, children);
        let state = self
            .fit_states
            .entry(parent_id)
            .or_insert_with(|| Rc::new(RefCell::new(FitState::default())))
            .clone();
        {
            let mut st = state.borrow_mut();
            st.thresholds = node
                .lists
                .get(&property_id::FIT_QUERY)
                .cloned()
                .unwrap_or_default();
            st.children = children
                .iter()
                .filter_map(|id| self.widgets.get(id).cloned())
                .collect();
            st.sink = self.event_sink.clone();
        }
        if self.fit_attached.insert(parent_id) {
            let tick_state = state.clone();
            parent.add_tick_callback(move |widget, _| {
                evaluate_fit(parent_id, widget, &tick_state);
                glib::ControlFlow::Continue
            });
        }
        // Measured after this frame's allocation; the tick handles resizes.
        let idle_parent = parent.clone();
        let idle_state = state.clone();
        let _ = glib::idle_add_local(move || {
            evaluate_fit(parent_id, &idle_parent, &idle_state);
            glib::ControlFlow::Break
        });
        evaluate_fit(parent_id, &parent, &state);
    }

    fn sync_stack_children(&mut self, parent_id: u32, children: &[u32], node: &HostNode) {
        let Some(parent) = self.widgets.get(&parent_id).cloned() else {
            return;
        };
        let Some(_bx) = parent.downcast_ref::<GtkBox>() else {
            return;
        };
        let Some(l) = layout::stack_layout(node) else {
            return;
        };
        let stack_align = layout::stack_align_option(node);
        // Fill propagation: a Hug child stack that contains a FILL child fills
        // the axis (resolved through the tree).
        for child_id in children {
            let Some(w) = self.widgets.get(child_id).cloned() else {
                continue;
            };
            let Some(cn) = self.tree.node(*child_id) else {
                continue;
            };
            let main = layout::main_axis_align(cn, l.orientation, &self.tree);
            let cross = layout::cross_axis_align(cn, l.orientation, stack_align, &self.tree);
            if layout::cross_axis_is_horizontal(l.orientation) {
                w.set_halign(cross);
                w.set_valign(main);
                w.set_hexpand(cross == Align::Fill);
                w.set_vexpand(main == Align::Fill);
            } else {
                w.set_halign(main);
                w.set_valign(cross);
                w.set_hexpand(main == Align::Fill);
                w.set_vexpand(cross == Align::Fill);
            }
        }
        if is_lazy(node) {
            if let Some(spacers) = self.lazy_spacers.remove(&parent_id) {
                if let Some(bx) = parent.downcast_ref::<GtkBox>() {
                    for w in spacers {
                        bx.remove(&w);
                    }
                }
            }
        }
        self.reconcile_box_children(&parent, children);
        self.sync_lazy_stack(parent_id, &parent, children.len(), node, l.orientation, 1);
    }

    /// Reserve a windowed lazy stack's virtual extent with leading/trailing
    /// spacer children and attach its `VISIBLE_RANGE` reporter (ADR-0014).
    fn sync_lazy_stack(
        &mut self,
        parent_id: u32,
        parent: &gtk::Widget,
        child_count: usize,
        node: &HostNode,
        orientation: gtk::Orientation,
        tracks: u32,
    ) {
        if !is_lazy(node) {
            return;
        }
        let count = node.u32_property(property_id::ITEM_COUNT, 0);
        let extent = node.f32_property(property_id::ITEM_EXTENT, 0.0);
        let first = node.u32_property(property_id::FIRST_ITEM_INDEX, 0);
        let spacing = node.f32_property(property_id::SPACING, 0.0).max(0.0);
        let stride = extent + spacing;
        let units = (child_count as u32 + tracks.max(1) - 1) / tracks.max(1);
        let extents = node.lists.get(&property_id::ITEM_EXTENTS);
        let first_offset = node.f32_property(property_id::FIRST_ITEM_OFFSET, first as f32 * stride);
        let total_extent = node.f32_property(
            property_id::TOTAL_EXTENT,
            count as f32 * extent + (count.saturating_sub(1) as f32) * spacing,
        );
        let window_extent = match extents {
            Some(values) => {
                values.iter().sum::<f32>()
                    + (values.len().saturating_sub(1) as f32) * spacing
            }
            None => units as f32 * extent + (units.saturating_sub(1) as f32) * spacing,
        };
        let leading = (first_offset - spacing).max(0.0);
        let trailing = (total_extent - first_offset - window_extent - spacing).max(0.0);

        let Ok(bx) = parent.clone().downcast::<GtkBox>() else {
            return;
        };
        let mut spacers = Vec::new();
        if leading > 0.0 {
            let spacer = gtk::Box::new(orientation, 0);
            if orientation == gtk::Orientation::Vertical {
                spacer.set_size_request(-1, leading.round() as i32);
            } else {
                spacer.set_size_request(leading.round() as i32, -1);
            }
            spacer.set_hexpand(false);
            spacer.set_vexpand(false);
            bx.prepend(&spacer);
            spacers.push(spacer.upcast());
        }
        if trailing > 0.0 {
            let spacer = gtk::Box::new(orientation, 0);
            if orientation == gtk::Orientation::Vertical {
                spacer.set_size_request(-1, trailing.round() as i32);
            } else {
                spacer.set_size_request(trailing.round() as i32, -1);
            }
            spacer.set_hexpand(false);
            spacer.set_vexpand(false);
            bx.append(&spacer);
            spacers.push(spacer.upcast());
        }
        self.lazy_spacers.insert(parent_id, spacers);

        let info = self
            .lazy_info
            .entry(parent_id)
            .or_insert_with(|| Rc::new(RefCell::new(LazyInfo::from_node(node))))
            .clone();
        {
            let mut info = info.borrow_mut();
            info.count = count;
            info.extent = extent;
            info.first = first;
            info.spacing = spacing;
            info.extents = extents.cloned().unwrap_or_default();
            info.first_offset = first_offset;
            info.total_extent = total_extent;
        }

        if self.lazy_attached.contains(&parent_id) {
            return;
        }
        let Some(sink) = self.event_sink.clone() else {
            return;
        };
        let Some(sw_widget) = parent.ancestor(gtk::ScrolledWindow::static_type()) else {
            return;
        };
        let Ok(sw) = sw_widget.downcast::<gtk::ScrolledWindow>() else {
            return;
        };
        let vertical = info.borrow().vertical;
        let adj = if vertical { sw.vadjustment() } else { sw.hadjustment() };
        let info_v = info.clone();
        let sink_v = sink.clone();
        let sw_v = sw.clone();
        let final_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let timer_v = final_timer.clone();
        adj.connect_value_changed(move |_| {
            report_lazy_range(&info_v, &sink_v, &sw_v, parent_id, false);
            // GTK has no scrollend: after the gesture goes quiet, force the
            // final same-range report so the engine releases prefetched rows
            // and settles a reveal (spec/EVENTS.md §Visible range).
            if let Some(src) = timer_v.borrow_mut().take() {
                src.remove();
            }
            let info_t = info_v.clone();
            let sink_t = sink_v.clone();
            let sw_t = sw_v.clone();
            let timer_t = timer_v.clone();
            let src = glib::timeout_add_local(
                Duration::from_millis(LAZY_FINAL_REPORT_MS),
                move || {
                    report_lazy_range(&info_t, &sink_t, &sw_t, parent_id, true);
                    *timer_t.borrow_mut() = None;
                    glib::ControlFlow::Break
                },
            );
            *timer_v.borrow_mut() = Some(src);
        });
        let info_c = info.clone();
        let sink_c = sink.clone();
        let sw_c = sw.clone();
        adj.connect_changed(move |_| {
            report_lazy_range(&info_c, &sink_c, &sw_c, parent_id, false);
        });
        self.lazy_attached.insert(parent_id);
    }

    /// Reconcile a `GtkGrid`'s children at their flattened cell positions (spec
    /// §GridRow): a `GRID_ROW`'s children are one row's cells; bare cells
    /// auto-flow row-major (column-major for a horizontal `LAZY_HGRID`).
    fn sync_grid_children(&mut self, parent_id: u32, _children: &[u32], node: &HostNode) {
        if is_lazy_grid(node) {
            self.sync_lazy_grid_children(parent_id, node);
            return;
        }
        let Some(parent) = self.widgets.get(&parent_id).cloned() else {
            return;
        };
        let Some(grid) = parent.downcast_ref::<gtk::Grid>() else {
            return;
        };
        let cells = layout::grid_cells(node, &self.tree);
        // SPACING → uniform row + column gap (HTML renders `gap` on grids).
        let gap = layout::spacing(node);
        grid.set_row_spacing(gap as u32);
        grid.set_column_spacing(gap as u32);
        // Per-cell alignment (LAYOUT.md): a `FILL`/greedy cell stretches on an
        // axis, anything else keeps its size and is positioned at the start.
        let grid_align = node.properties.get(&property_id::ALIGNMENT).copied().unwrap_or(0);
        for (cell, _, _) in &cells {
            if let (Some(w), Some(cn)) = (self.widgets.get(cell), self.tree.node(*cell)) {
                w.set_halign(layout::grid_cell_align(cn, layout::Axis::Horizontal, grid_align));
                w.set_valign(layout::grid_cell_align(cn, layout::Axis::Vertical, grid_align));
            }
        }
        if grid_matches(grid, &cells, &self.widgets) {
            return;
        }
        // Rebuild: remove all current children, then attach at target cells.
        for w in child_widgets(&parent) {
            grid.remove(&w);
        }
        for (cell, row, col) in &cells {
            if let Some(w) = self.widgets.get(cell) {
                grid.attach(w, *col as i32, *row as i32, 1, 1);
            }
        }
    }

    /// Reconcile a windowed lazy grid: cells attach to the inner `GtkGrid`;
    /// the wrapper `GtkBox` reserves the virtual extent with spacers.
    fn sync_lazy_grid_children(&mut self, parent_id: u32, node: &HostNode) {
        let Some(wrapper) = self.widgets.get(&parent_id).cloned() else {
            return;
        };
        let Some(grid) = self.lazy_grids.get(&parent_id).cloned() else {
            return;
        };
        let cells = layout::grid_cells(node, &self.tree);
        let gap = layout::spacing(node);
        grid.set_row_spacing(gap as u32);
        grid.set_column_spacing(gap as u32);
        let grid_align = node.properties.get(&property_id::ALIGNMENT).copied().unwrap_or(0);
        for (cell, _, _) in &cells {
            if let (Some(w), Some(cn)) = (self.widgets.get(cell), self.tree.node(*cell)) {
                w.set_halign(layout::grid_cell_align(cn, layout::Axis::Horizontal, grid_align));
                w.set_valign(layout::grid_cell_align(cn, layout::Axis::Vertical, grid_align));
            }
        }
        if !grid_matches(&grid, &cells, &self.widgets) {
            let grid_widget: gtk::Widget = grid.clone().upcast();
            for w in child_widgets(&grid_widget) {
                grid.remove(&w);
            }
            for (cell, row, col) in &cells {
                if let Some(w) = self.widgets.get(cell) {
                    grid.attach(w, *col as i32, *row as i32, 1, 1);
                }
            }
        }
        let tracks = layout::grid_track(node).unwrap_or(1).max(1);
        let orientation = if node.component_type == component_type::LAZY_HGRID {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        };
        self.sync_lazy_stack(parent_id, &wrapper, cells.len(), node, orientation, tracks);
    }

    /// Reconcile a `GtkScrolledWindow`: exactly one child (the first).
    fn sync_scroll_children(&mut self, parent_id: u32, children: &[u32]) {
        let Some(parent) = self.widgets.get(&parent_id).cloned() else {
            return;
        };
        let Some(sw) = parent.downcast_ref::<gtk::ScrolledWindow>() else {
            return;
        };
        let want: Option<gtk::Widget> = children
            .first()
            .and_then(|id| self.widgets.get(id).cloned());
        if sw.child().as_ref() != want.as_ref() {
            if let Some(w) = want {
                sw.set_child(Some(&w));
            } else {
                sw.set_child(None::<&gtk::Widget>);
            }
        }
    }

    /// Reconcile a `GtkOverlay`: every child is an overlay (later = drawn on top),
    /// keeps its own size unless it is effectively `FILL`, and is positioned by
    /// the ZStack's `ALIGNMENT` on **both** axes (default Leading/Start) —
    /// spec/PRIMITIVES.md §ZStack.
    fn sync_overlay_children(&mut self, parent_id: u32, children: &[u32], node: &HostNode) {
        let Some(parent) = self.widgets.get(&parent_id).cloned() else {
            return;
        };
        let Some(ov) = parent.downcast_ref::<gtk::Overlay>() else {
            return;
        };
        let raw_align = node.properties.get(&property_id::ALIGNMENT).copied().unwrap_or(0);
        let target: Vec<gtk::Widget> = children
            .iter()
            .filter_map(|id| self.widgets.get(id).cloned())
            .collect();
        // Apply per-child alignment on every reconcile (cheap; needed even when
        // the child set is unchanged, e.g. an ALIGNMENT delta).
        let position = |child_id: &u32, w: &gtk::Widget| {
            let Some(cn) = self.tree.node(*child_id) else {
                return;
            };
            let halign = if layout::effective_fill(cn, layout::Axis::Horizontal, false, &self.tree) {
                Align::Fill
            } else {
                layout::align_h(raw_align)
            };
            let valign = if layout::effective_fill(cn, layout::Axis::Vertical, false, &self.tree) {
                Align::Fill
            } else {
                layout::align_v(raw_align)
            };
            w.set_halign(halign);
            w.set_valign(valign);
        };
        if child_widgets(&parent) == target {
            for (child_id, w) in children.iter().zip(&target) {
                position(child_id, w);
            }
            return;
        }
        for w in child_widgets(&parent) {
            ov.remove_overlay(&w);
        }
        for (child_id, w) in children.iter().zip(&target) {
            position(child_id, w);
            ov.add_overlay(w);
        }
    }

    /// Re-append the tree-ordered child widgets to a box (order/content diff).
    fn reconcile_box_children(&mut self, parent: &gtk::Widget, children: &[u32]) {
        let current = child_widgets(parent);
        let target: Vec<gtk::Widget> = children
            .iter()
            .filter_map(|id| self.widgets.get(id).cloned())
            .collect();
        if current == target {
            return;
        }
        if let Ok(bx) = parent.clone().downcast::<GtkBox>() {
            for w in current {
                bx.remove(&w);
            }
            for w in &target {
                bx.append(w);
            }
        }
    }

    /// Reconcile a navigation slot's pages against the app's current destination.
    /// The slot carries exactly one child — the current destination subtree —
    /// plus a `ROUTE` string and a `NAV_DEPTH` (U32) back-stack depth. The
    /// adapter reconciles the `AdwNavigationView` page stack **by depth**:
    ///
    /// - **deeper than the current stack** → `push` a new page for the route,
    /// - **shallower** → `pop` pages down to the target depth (back, or a
    ///   deep-link stack reset),
    /// - **same depth, new route** → **replace** the top page (a guard
    ///   redirect / `replace()`),
    /// - **same depth, same route** → refresh the top page's content in place
    ///   (a signal-driven update of the current destination).
    ///
    /// The back-stack stays app-owned; the `AdwNavigationView` is only the
    /// renderer's rendered-output cache of it. Programmatic pops here are
    /// guarded so they never re-emit as a back request.
    fn sync_navigation_children(&mut self, slot_id: u32, children: &[u32], node: &HostNode) {
        let Some(nav) = self.nav_views.get(&slot_id).cloned() else {
            return;
        };
        let Some(target) = children
            .first()
            .and_then(|id| self.widgets.get(id).cloned())
        else {
            return;
        };
        // Without a ROUTE the slot is not a navigation slot (the renderer would
        // not have promoted it). Depth defaults to 1.
        let route = node.string_property(property_id::ROUTE).unwrap_or_default();
        let depth = node.u32_property(property_id::NAV_DEPTH, 1).max(1) as usize;
        // Custom chrome mode: the developer owns all nav UI → no native chrome.
        let custom_chrome = is_custom_chrome(node);

        let stack = self.nav_pages.entry(slot_id).or_default().clone();
        self.attach_nav_back(slot_id, &nav, &stack);

        let mut pages = stack.borrow_mut();

        // Pop down to the app's depth (an app-driven pop or a stack reset). The
        // `popped` signal fires for each, so the reconciling flag suppresses it
        // (and we pop the mirror here, not in the handler).
        if let Some(flag) = self.nav_reconciling.get(&slot_id).cloned() {
            flag.set(true);
        }
        while pages.len() > depth {
            nav.pop();
            pages.pop();
        }
        if let Some(flag) = self.nav_reconciling.get(&slot_id).cloned() {
            flag.set(false);
        }

        if pages.is_empty() {
            // Root page: push the current destination.
            let page = nav_page(route, route, &target, custom_chrome);
            nav.push(&page);
            pages.push(page);
            return;
        }

        let top = pages.last().expect("non-empty").clone();
        match nav_action(pages.len(), depth, top.tag().as_deref(), route) {
            NavAction::Refresh => {
                // Same destination route → refresh content in place (signal
                // update, or a re-emit of the current destination on a
                // user-initiated back that already popped the page).
                top.set_child(Some(&target));
            }
            NavAction::Push => {
                // Deeper than the current stack → push a new page.
                let page = nav_page(route, route, &target, custom_chrome);
                nav.push(&page);
                pages.push(page);
            }
            NavAction::Replace => {
                // Same depth, different route → replace the top page (a guard
                // redirect / `replace()`, or a stack reset that kept this page).
                top.set_child(Some(&target));
                top.set_tag(Some(route));
                top.set_title(route);
            }
        }
    }

    /// Wire the native back affordance of a navigation slot once: when a page
    /// is popped (the header-bar back button, or a swipe/gesture), drop it from
    /// the adapter's page mirror and emit `Event::Navigate { url: None }` so the
    /// app pops its own back-stack and re-emits the previous destination.
    /// Suppressed while the renderer pops pages itself during reconcile.
    fn attach_nav_back(
        &mut self,
        slot_id: u32,
        nav: &NavigationView,
        stack: &Rc<RefCell<Vec<libadwaita::NavigationPage>>>,
    ) {
        if self.nav_reconciling.contains_key(&slot_id) {
            return;
        }
        let flag = Rc::new(Cell::new(false));
        self.nav_reconciling.insert(slot_id, flag.clone());
        let stack = stack.clone();
        if let Some(sink) = self.event_sink.clone() {
            nav.connect_popped(move |_nav, page| {
                if flag.get() {
                    return; // renderer-driven pop: the mirror is managed here
                }
                if let Ok(mut pages) = stack.try_borrow_mut() {
                    pages.retain(|p| p != page);
                }
                sink.borrow_mut()(Event::Navigate { url: None });
            });
        }
    }
}

/// The native widget kind a component type maps to (pure, headless-testable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetKind {
    /// `VSTACK`/`HSTACK`/`LAZY_VSTACK`/`LAZY_HSTACK` → `GtkBox`.
    Stack,
    /// `TEXT` → `GtkLabel`.
    Text,
    /// `BUTTON` → `GtkButton`.
    Button,
    /// `GRID`/`LAZY_VGRID`/`LAZY_HGRID` → `GtkGrid`.
    Grid,
    /// `SCROLLVIEW` → `GtkScrolledWindow`.
    ScrollView,
    /// `ZSTACK` → `GtkOverlay`.
    Overlay,
    /// `SPACER` → an expanding empty box.
    Spacer,
    /// `IMAGE` → `GtkPicture`.
    Image,
    /// `ICON` → `GtkImage` (`ICON_NAME` → a native themed icon).
    Icon,
    /// `TOGGLE` → `GtkSwitch`/`GtkCheckButton`/`GtkToggleButton` (`TOGGLE_STYLE`).
    Toggle,
    /// `SLIDER` → `GtkScale`.
    Slider,
    /// `TEXT_FIELD` → `GtkEntry`.
    TextField,
    /// `TEXT_EDITOR` → `GtkTextView`.
    TextEditor,
    /// `COLOR` → `GtkDrawingArea` (solid fill).
    Color,
    /// `SHAPE` → `GtkDrawingArea` (`SHAPE_KIND`).
    Shape,
    /// `DIVIDER` → `GtkSeparator`.
    Divider,
    /// `PROGRESS_VIEW` → `GtkProgressBar`/`GtkSpinner`.
    ProgressView,
    /// `GAUGE` → `GtkLevelBar`.
    Gauge,
    /// `STEPPER` → `GtkSpinButton`.
    Stepper,
    /// `DATE_PICKER` → `GtkCalendar`.
    DatePicker,
    /// `PICKER` → `GtkDropDown` (options are children).
    Picker,
    /// `MENU` → `GtkMenuButton`.
    Menu,
    /// `COLOR_PICKER` → `GtkColorButton`.
    ColorPicker,
    /// `VIDEO` → a media container (the video surface; playback is owned by the
    /// `MEDIA_CONTROLLER` it references; see [`GtkRenderer::sync_media`]).
    Media,
    /// `MEDIA_CONTROLLER` → **no widget**. Ownership of a media playback is not a
    /// visual: the controller is layout-transparent (no element, no space, no
    /// spacing) and never attaches to a parent. Its playback is driven by
    /// [`GtkRenderer::sync_media`] (spec/MEDIA.md).
    Invisible,
    /// `VIEW_THAT_FITS` → a size-taking slot that shows one candidate selected
    /// by its allocated width and reports `FIT_CHANGED`.
    Fit,
    /// Any component the renderer does not map yet → a blank `GtkLabel`.
    Blank,
}

/// Map a component type to its native widget kind.
pub fn widget_kind(component_type: u16) -> WidgetKind {
    match component_type {
        component_type::VSTACK
        | component_type::HSTACK
        | component_type::LAZY_VSTACK
        | component_type::LAZY_HSTACK
        // A proxy view (spec/PROXY.md) is a transparent container: render it as a
        // stack box so the spliced (id-remapped) origin subtree lays out in place.
        | component_type::PROXY_VIEW => WidgetKind::Stack,
        component_type::VIEW_THAT_FITS => WidgetKind::Fit,
        component_type::TEXT => WidgetKind::Text,
        component_type::BUTTON => WidgetKind::Button,
        component_type::GRID
        | component_type::LAZY_VGRID
        | component_type::LAZY_HGRID => WidgetKind::Grid,
        component_type::SCROLLVIEW => WidgetKind::ScrollView,
        component_type::ZSTACK => WidgetKind::Overlay,
        component_type::SPACER => WidgetKind::Spacer,
        component_type::IMAGE => WidgetKind::Image,
        component_type::ICON => WidgetKind::Icon,
        component_type::VIDEO => WidgetKind::Media,
        component_type::MEDIA_CONTROLLER => WidgetKind::Invisible,
        component_type::TOGGLE => WidgetKind::Toggle,
        component_type::SLIDER => WidgetKind::Slider,
        component_type::TEXT_FIELD => WidgetKind::TextField,
        component_type::TEXT_EDITOR => WidgetKind::TextEditor,
        component_type::COLOR => WidgetKind::Color,
        component_type::SHAPE => WidgetKind::Shape,
        component_type::DIVIDER => WidgetKind::Divider,
        component_type::PROGRESS_VIEW => WidgetKind::ProgressView,
        component_type::GAUGE => WidgetKind::Gauge,
        component_type::STEPPER => WidgetKind::Stepper,
        component_type::DATE_PICKER => WidgetKind::DatePicker,
        component_type::PICKER => WidgetKind::Picker,
        component_type::MENU => WidgetKind::Menu,
        component_type::COLOR_PICKER => WidgetKind::ColorPicker,
        _ => WidgetKind::Blank,
    }
}

/// Whether a node is a navigation slot: a stack container carrying the `ROUTE`
/// property (a `NavigationContainer`, spec/DSL.md §4.5). Such nodes render as
/// the platform's native navigation container (`AdwNavigationView`) instead of
/// an in-place `GtkBox` child swap.
fn is_nav_slot(node: &HostNode) -> bool {
    matches!(
        node.component_type,
        component_type::VSTACK | component_type::HSTACK
    ) && node.string_property(property_id::ROUTE).is_some()
}

/// Whether a navigation slot is in `Custom` chrome mode (`NAV_CHROME` 0x201B
/// enum: `PlatformDefault`=0, `Custom`=1; missing = `PlatformDefault`): the
/// developer owns all navigation UI, so the renderer adds no chrome (no native
/// header-bar back button).
fn is_custom_chrome(node: &HostNode) -> bool {
    node.f32_property(property_id::NAV_CHROME, 0.0).round() as u8 == 1
}

/// The native page action for the current destination, decided by depth
/// (spec DSL.md §4.5): a `NavigationContainer` emits `ROUTE` + `NAV_DEPTH` on
/// its slot, and the adapter reconciles its page stack by depth.
///
/// - `Refresh` — the visible page already shows this route: update its content
///   in place (a signal-driven update, or a re-emit after a user-initiated
///   back that already popped the page).
/// - `Push` — deeper than the current stack: push a new page (a normal push, or
///   a single-step deep-link landing deeper).
/// - `Replace` — same depth, different route: replace the top page (a guard
///   redirect / `replace()`, or a stack reset that kept this page).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavAction {
    Refresh,
    Push,
    Replace,
}

/// The pure depth-vs-stack decision (headless-testable; see
/// [`GtkRenderer::sync_navigation_children`] for the pop-down step).
fn nav_action(stack_len: usize, depth: usize, top_tag: Option<&str>, route: &str) -> NavAction {
    if top_tag == Some(route) {
        NavAction::Refresh
    } else if stack_len < depth {
        NavAction::Push
    } else {
        NavAction::Replace
    }
}

/// Whether a component type reconciles native children (a container).
fn is_container(component_type: u16) -> bool {
    matches!(
        component_type,
        component_type::VSTACK
            | component_type::HSTACK
            | component_type::LAZY_VSTACK
            | component_type::LAZY_HSTACK
            | component_type::GRID
            | component_type::LAZY_VGRID
            | component_type::LAZY_HGRID
            | component_type::SCROLLVIEW
            | component_type::ZSTACK
            // A wrapper-model `VIDEO` surface hosts its custom style's controls as
            // children (spec DSL.md §5.7); the video output itself is not a widget.
            | component_type::VIDEO
            // A VIEW_THAT_FITS slot hosts its candidate(s) as children.
            | component_type::VIEW_THAT_FITS
    )
}

/// Whether a composite control body lays out horizontally: a `BUTTON` body is a
/// row (the HTML renderer's `.pathland-button` is `display:inline-flex`);
/// `TOGGLE`/`MENU` bodies stay vertical (HTML wraps those as block/inline-block).
fn composite_horizontal(component_type: u16) -> bool {
    component_type == component_type::BUTTON
}

/// Whether a semantic control has a custom body (Composite Override Mode):
/// children present → the control renders the child tree wrapped in its native
/// shell instead of its default chrome.
fn is_composite(node: &HostNode) -> bool {
    !node.children.is_empty()
        && matches!(
            node.component_type,
            component_type::BUTTON | component_type::TOGGLE | component_type::MENU
        )
}

/// Whether a node **owns a media playback** — a `MEDIA_CONTROLLER` (spec/MEDIA.md).
/// Playback identity is the controller's node id; the `VIDEO` surfaces that
/// reference it render the output but never own the stream.
fn is_media_controller(node: &HostNode) -> bool {
    node.component_type == component_type::MEDIA_CONTROLLER
}

/// The asset root directory (set once by a foreign host before `run`, via
/// `pathland_gtk_set_asset_root`): web-style `/_pathland/...` source paths
/// resolve against it so a desktop host can play/serve local copies of the
/// same assets. Empty = sources used as-is.
static ASSET_ROOT: Mutex<Option<String>> = Mutex::new(None);

/// Set the asset root (see [`ASSET_ROOT`]). Returns the previous value.
pub fn set_asset_root(root: String) -> Option<String> {
    *ASSET_ROOT.lock().unwrap() = Some(root);
    ASSET_ROOT.lock().unwrap().clone()
}

/// Resolve a media/image source path: `/_pathland/<rest>` → `<root>/<rest>`
/// when an asset root is configured, otherwise the source unchanged.
fn resolve_asset(source: &str) -> String {
    let rest = source.strip_prefix("/_pathland/");
    match (rest, ASSET_ROOT.lock().unwrap().as_deref()) {
        (Some(rest), Some(root)) if !root.is_empty() => {
            let root = root.trim_end_matches('/');
            if root.is_empty() {
                source.to_string()
            } else {
                format!("{root}/{rest}")
            }
        }
        _ => source.to_string(),
    }
}

/// Monotonic milliseconds (for echo-suppression windows), measured from the
/// first call.
fn monotonic_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Debounce for coalescing `MEDIA_POSITION` seeks: a drag floods writes, and a
/// GStreamer FLUSH seek can block the caller — one seek per interval, applied
/// off the input signal path (the last target wins).
const SEEK_DEBOUNCE_MS: u64 = 80;

/// A slider drag session is considered ended when no value-change arrives for
/// this long (the settle fallback for `GtkScale` drags, whose release can be
/// consumed by the scale's own gesture and never reach `GestureClick::released`).
const DRAG_SETTLE_MS: u64 = 150;

/// Quiet period after a lazy scroll before the final same-range report.
const LAZY_FINAL_REPORT_MS: u64 = 150;

/// Whether a `MEDIA_POSITION` write is a real seek (a user drag) rather than
/// the app's echo of its own `MEDIA_TIME_UPDATED` — within 0.25s of the
/// current position it is an echo and must not interrupt playback.
/// Whether a `MEDIA_POSITION` write is a real seek rather than the app echoing
/// the renderer's own `MEDIA_TIME_UPDATED` report back (spec/EVENTS.md Media).
/// Compared against the **last-reported** position, so a network-delayed echo is
/// recognized at any latency; a write within `0.25 s` of the report is a no-op
/// seek and suppressed.
fn should_seek(last_reported_seconds: f64, target_seconds: f64) -> bool {
    (last_reported_seconds - target_seconds).abs() > 0.25
}

/// Whether a `MEDIA_POSITION` target is a CHANGE worth evaluating (vs the same
/// retained value re-read on every reconcile): the seek runs only on deltas,
/// mirroring the web client (which applies `MEDIA_POSITION` when the emitter
/// re-sends it). The very first read is always a change.
fn seek_target_changed(previous: Option<f32>, target_seconds: f64) -> bool {
    match previous {
        None => true,
        Some(prev) => (f64::from(prev) - target_seconds).abs() > 0.01,
    }
}

/// Seek to `pos` at `rate`, preserving the playback rate. A plain
/// `seek_simple` always seeks at rate 1.0, so it would silently drop a
/// `MEDIA_RATE` the app had set.
fn seek_with_rate(pipeline: &gst::Pipeline, rate: f64, pos: gst::ClockTime) {
    let _ = pipeline.seek(
        rate,
        gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
        gst::SeekType::Set,
        pos,
        gst::SeekType::None,
        gst::ClockTime::ZERO,
    );
}

/// The `MEDIA_TIME_UPDATED` cadence — ~30/s (≈ every 33 ms of playback
/// progress), the sampling interval both the worker's position poll and the
/// main-thread report router run at (spec/EVENTS.md Media; parity with the
/// web client's 33 ms sampler).
const TIME_REPORT_MAX_INTERVAL_S: f32 = 1.0 / 30.0;

/// Whether a `MEDIA_TIME_UPDATED` should be reported: the playback position
/// advanced at least one cadence step (`TIME_REPORT_MAX_INTERVAL_S` — ~30/s)
/// since the last report, the cadence the web client shares so both renderers
/// report ~30×/s while playing.
fn should_report_time(last_seconds: f32, current_seconds: f32) -> bool {
    (current_seconds - last_seconds).abs() >= TIME_REPORT_MAX_INTERVAL_S
}

/// A control message from the GTK main thread to a media player's worker
/// thread (which owns the pipeline). Sends are non-blocking and unbounded; the
/// worker applies the operation off the main thread.
enum MediaControl {
    /// Apply the app's requested playback state (a no-op if unchanged).
    Play(bool),
    /// Seek to a position in seconds (a GStreamer FLUSH seek).
    Seek(f32),
    /// Set the volume (0..1).
    Volume(f32),
    /// Mute/unmute (independent of volume).
    Muted(bool),
    /// Loop the resource on end.
    Loop(bool),
    /// Set the playback rate (1.0 = normal).
    Rate(f32),
    /// Release the pipeline and end the worker thread.
    Stop,
}

/// A report from the media worker thread back to the GTK main thread, where the
/// echo-guard/suppress logic runs before the app sees the event.
enum MediaReport {
    /// The raw stream position in seconds.
    Position(f32),
    /// The resource duration became known/changed, in seconds.
    Duration(f32),
    /// A seek was just applied (start the post-seek echo-suppression window).
    SeekApplied,
    /// The stream reached end-of-stream.
    Ended,
    /// The stream failed.
    Error,
}

/// A renderer-owned media player: a worker thread owns the GStreamer `playbin`
/// pipeline (state, seeks, position, bus) so the GTK main thread never makes a
/// blocking GStreamer call; the main thread holds only the seek debounce and
/// echo-guard cells and the channels to/from the worker. The app owns all
/// playback state; this is only the rendered output (the desktop analog of the
/// web client's hidden `<audio>`).
struct MediaPlayer {
    /// The resolved source it was created for (to detect a source change).
    source: String,
    /// The position of the last `MEDIA_TIME_UPDATED` this renderer reported —
    /// the echo guard for `MEDIA_POSITION` writes (spec/EVENTS.md Media: a
    /// write matching the last reported position is the app echoing the report
    /// back, not a seek, and must not seek regardless of network latency).
    last_reported: Rc<Cell<f32>>,
    /// The last `MEDIA_POSITION` value this renderer processed — the seek is
    /// evaluated only when the target CHANGES (mirrors the web client, which
    /// acts on `MEDIA_POSITION` deltas). The app's command signal stays fixed
    /// during playback, so re-reading it on every reconcile must not re-seek
    /// to the stale target as the stream advances.
    last_seek: Rc<Cell<Option<f32>>>,
    /// The latest coalesced seek target awaiting the debounce timer (a drag
    /// floods `MEDIA_POSITION`; only the last target wins).
    pending_seek: Rc<RefCell<Option<f32>>>,
    /// The debounced seek source: sends the LATEST `pending_seek` to the worker
    /// on the main context AFTER the input signal handler returns, coalescing a
    /// drag's many `MEDIA_POSITION` writes into at most one seek per interval.
    /// The GStreamer FLUSH seek itself runs on the worker thread.
    seek_timer: Rc<RefCell<Option<glib::SourceId>>>,
    /// The control channel to the worker thread (non-blocking sends).
    ctrl: mpsc::Sender<MediaControl>,
    /// The main-thread source that drains the worker's reports into the sink.
    /// Removed on teardown so a dead node's pipeline is released.
    result_timer: Option<glib::SourceId>,
    /// The worker thread (joined on teardown).
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MediaPlayer {
    /// Cancel the report router and the debounced seek, release the pipeline
    /// (via the worker) and join the worker thread.
    fn teardown(mut self) {
        if let Some(timer) = self.result_timer.take() {
            timer.remove();
        }
        if let Some(seek) = self.seek_timer.borrow_mut().take() {
            seek.remove();
        }
        let _ = self.ctrl.send(MediaControl::Stop);
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }

    /// Arm (or keep) the debounced seek: a one-shot main-context timeout that
    /// hands the LATEST `pending_seek` to the worker — coalescing a drag's many
    /// `MEDIA_POSITION` writes into at most one seek per interval, OFF the input
    /// signal path. The FLUSH seek runs on the worker thread, so a
    /// continuous-seek app can never block the UI in GStreamer's seek.
    fn arm_seek(&self) {
        if self.seek_timer.borrow().is_some() {
            return; // a debounce is already pending; it will apply the latest target
        }
        let ctrl = self.ctrl.clone();
        let pending = self.pending_seek.clone();
        let timer = self.seek_timer.clone();
        let id = glib::timeout_add_local(Duration::from_millis(SEEK_DEBOUNCE_MS), move || {
            if let Some(target) = pending.borrow_mut().take() {
                let _ = ctrl.send(MediaControl::Seek(target));
            }
            *timer.borrow_mut() = None;
            glib::ControlFlow::Break
        });
        *self.seek_timer.borrow_mut() = Some(id);
    }
}

/// The media worker loop: owns the `playbin` pipeline and performs every
/// GStreamer operation — state changes, seeks, the position query, and the bus
/// drain — off the GTK main thread, so no GStreamer call can freeze the UI
/// (audio keeps playing on its own streaming threads, but a blocking query or
/// seek on the main loop is exactly the "UI stops responding some time into a
/// song" class of bug). Raw positions and lifecycle events are reported back
/// over `report_tx`; the main thread applies the echo-guard/suppress logic.
fn media_worker_loop(
    pipeline: gst::Pipeline,
    playbin: gst::Element,
    ctrl_rx: mpsc::Receiver<MediaControl>,
    report_tx: mpsc::Sender<MediaReport>,
) {
    let mut playing = false;
    let mut last_state_playing: Option<bool> = None;
    let mut last_volume: Option<f32> = None;
    let mut last_muted: Option<bool> = None;
    let mut looping = false;
    // The playback rate (`MEDIA_RATE`, 1.0 = normal). GStreamer changes rate via a
    // rate-seeking seek, so every later seek re-applies it (a plain `seek_simple`
    // would silently reset the rate to 1.0).
    let mut rate: f64 = 1.0;
    let mut last_duration: Option<f32> = None;
    let mut reporting = true;
    loop {
        // Block up to the poll interval for a control message, then fall
        // through to the periodic bus drain + position poll (~30 Hz — the
        // native `MEDIA_TIME_UPDATED` source; the main thread gates it at
        // TIME_REPORT_MAX_INTERVAL_S).
        match ctrl_rx.recv_timeout(Duration::from_millis(33)) {
            Ok(MediaControl::Play(p)) => {
                if last_state_playing != Some(p) {
                    last_state_playing = Some(p);
                    playing = p;
                    let _ = pipeline.set_state(if p {
                        gst::State::Playing
                    } else {
                        gst::State::Paused
                    });
                }
            }
            Ok(MediaControl::Seek(target)) => {
                seek_with_rate(&pipeline, rate, gst::ClockTime::from_seconds_f64(f64::from(target)));
                let _ = report_tx.send(MediaReport::SeekApplied);
            }
            Ok(MediaControl::Volume(volume)) => {
                if last_volume != Some(volume) {
                    last_volume = Some(volume);
                    let _ = playbin.set_property("volume", f64::from(volume));
                }
            }
            Ok(MediaControl::Muted(muted)) => {
                if last_muted != Some(muted) {
                    last_muted = Some(muted);
                    let _ = playbin.set_property("mute", muted);
                }
            }
            Ok(MediaControl::Loop(l)) => {
                looping = l;
            }
            Ok(MediaControl::Rate(r)) => {
                // Rate is applied as a rate-seeking seek from the current position
                // (GStreamer has no standalone rate setter). Sign/zero are clamped
                // out: reverse playback is not a transport control Pathland models.
                let r = f64::from(r);
                if r > 0.0 && (r - rate).abs() > 1e-3 {
                    rate = r;
                    let pos = pipeline
                        .query_position::<gst::ClockTime>()
                        .unwrap_or(gst::ClockTime::ZERO);
                    seek_with_rate(&pipeline, rate, pos);
                }
            }
            Ok(MediaControl::Stop) => {
                let _ = pipeline.set_state(gst::State::Null);
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // Drain the pipeline bus (a blocking wait is safe off the main thread):
        // EOS → MEDIA_ENDED (and, when looping, restart from 0), an error →
        // play-state false (so the app's play button isn't left stuck on a failed
        // stream).
        if let Some(bus) = pipeline.bus() {
            loop {
                match bus.timed_pop(gst::ClockTime::ZERO) {
                    Some(msg) => match msg.view() {
                        gst::MessageView::Eos(_) => {
                            let _ = report_tx.send(MediaReport::Ended);
                            if looping {
                                // Loop: report the end, then restart from 0 (keeping
                                // the current playback rate).
                                seek_with_rate(&pipeline, rate, gst::ClockTime::ZERO);
                                let _ = pipeline.set_state(gst::State::Playing);
                                playing = true;
                            } else {
                                playing = false;
                            }
                        }
                        gst::MessageView::Error(err) => {
                            eprintln!(
                                "pathland-gtk media error: {}",
                                err.error().message()
                            );
                            playing = false;
                            let _ = report_tx.send(MediaReport::Error);
                        }
                        _ => {}
                    },
                    None => break,
                }
            }
        }

        // Report the duration once it becomes known, and whenever it changes
        // (the resource load is asynchronous).
        if reporting {
            if let Some(seconds) = playbin
                .query_duration::<gst::ClockTime>()
                .map(|t| t.nseconds() as f32 / 1_000_000_000.0)
                .filter(|s| *s > 0.0)
            {
                if last_duration != Some(seconds)
                    && report_tx.send(MediaReport::Duration(seconds)).is_err()
                {
                    reporting = false;
                } else {
                    last_duration = Some(seconds);
                }
            }
        }

        // Report the stream position while playing (the renderer's native
        // cadence — this poll runs at ~30 Hz; the main thread decides whether to
        // forward it, gated at TIME_REPORT_MAX_INTERVAL_S by should_report_time).
        // Stop polling once the report channel is gone.
        if playing && reporting {
            if let Some(seconds) = playbin
                .query_position::<gst::ClockTime>()
                .map(|t| t.nseconds() as f32 / 1_000_000_000.0)
            {
                if report_tx.send(MediaReport::Position(seconds)).is_err() {
                    reporting = false;
                }
            }
        }
    }
}

/// Build a `playbin` pipeline for a resolved local media file. GStreamer is
/// initialized once per process (a no-op when already done).
fn build_playbin(resolved: &str) -> Option<(gst::Pipeline, gst::Element)> {
    static INIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*INIT.get_or_init(|| gst::init().is_ok()) {
        return None;
    }
    let pipeline = gst::Pipeline::new();
    let playbin = gst::ElementFactory::make("playbin").build().ok()?;
    pipeline.add(&playbin).ok()?;
    playbin.set_property("uri", file_uri(resolved));
    playbin.sync_state_with_parent().ok()?;
    Some((pipeline, playbin))
}

/// A `file://` URI for a local path (percent-encoding the characters that break
/// a URI).
fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    for ch in path.chars() {
        match ch {
            ' ' => uri.push_str("%20"),
            '#' => uri.push_str("%23"),
            '?' => uri.push_str("%3F"),
            '%' => uri.push_str("%25"),
            _ => uri.push(ch),
        }
    }
    uri
}

/// The current child widgets of a native widget, in child/draw order.
fn child_widgets(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut out = Vec::new();
    let mut c = widget.first_child();
    while let Some(w) = c {
        out.push(w.clone());
        c = w.next_sibling();
    }
    out
}

/// Whether a grid's cells already sit at their target (row, col) positions.
fn grid_matches(
    grid: &gtk::Grid,
    cells: &[(u32, u32, u32)],
    widgets: &HashMap<u32, gtk::Widget>,
) -> bool {
    if child_widgets(&grid.clone().upcast()).len() != cells.len() {
        return false;
    }
    for (cell, row, col) in cells {
        let Some(w) = widgets.get(cell) else {
            return false;
        };
        if grid.child_at(*col as i32, *row as i32).as_ref() != Some(w) {
            return false;
        }
    }
    true
}

/// Build the base native widget for a node (no children attached, no input
/// controllers — those are attached later in [`GtkRenderer::update`]).
fn build_widget(node: &HostNode) -> gtk::Widget {
    // A navigation slot renders as the native navigation container.
    if is_nav_slot(node) {
        return NavigationView::new().upcast();
    }
    match widget_kind(node.component_type) {
        WidgetKind::Stack => stack_widget(node),
        WidgetKind::Fit => {
            let bx = GtkBox::new(gtk::Orientation::Vertical, 0);
            bx.set_hexpand(true);
            bx.set_halign(Align::Fill);
            bx.upcast()
        }
        WidgetKind::Text => Label::new(Some(node.text.as_deref().unwrap_or(""))).upcast(),
        WidgetKind::Button => Button::with_label(node.text.as_deref().unwrap_or("")).upcast(),
        WidgetKind::Grid => {
            if is_lazy_grid(node) {
                let horizontal = node.component_type == component_type::LAZY_HGRID;
                let wrapper = GtkBox::new(
                    if horizontal {
                        gtk::Orientation::Horizontal
                    } else {
                        gtk::Orientation::Vertical
                    },
                    0,
                );
                let grid = gtk::Grid::new();
                if horizontal {
                    grid.set_halign(Align::Start);
                    grid.set_valign(Align::Fill);
                    grid.set_vexpand(true);
                } else {
                    grid.set_halign(Align::Fill);
                    grid.set_valign(Align::Start);
                    grid.set_hexpand(true);
                }
                wrapper.append(&grid);
                return wrapper.upcast();
            }
            let grid = gtk::Grid::new();
            grid.set_halign(Align::Fill);
            grid.set_valign(Align::Fill);
            grid.upcast()
        }
        WidgetKind::ScrollView => {
            let sw = gtk::ScrolledWindow::new();
            sw.set_halign(Align::Fill);
            sw.set_valign(Align::Fill);
            sw.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
            sw.upcast()
        }
        WidgetKind::Overlay => gtk::Overlay::new().upcast(),
        WidgetKind::Spacer => {
            let bx = GtkBox::new(gtk::Orientation::Vertical, 0);
            bx.set_hexpand(true);
            bx.set_vexpand(true);
            bx.upcast()
        }
        WidgetKind::Image => gtk::Picture::new().upcast(),
        WidgetKind::Icon => gtk::Image::new().upcast(),
        // A `VIDEO` surface: a media container (the surface; the stream itself
        // renders via its controller). A custom video style renders its own body
        // container.
        WidgetKind::Media => GtkBox::new(gtk::Orientation::Vertical, 0).upcast(),
        // A `MEDIA_CONTROLLER` is never attached to a parent, so this widget is
        // created and discarded; `sync_node` skips the whole create/attach path
        // for it. Kept exhaustive for `widget_kind`.
        WidgetKind::Invisible => GtkBox::new(gtk::Orientation::Vertical, 0).upcast(),
        WidgetKind::Toggle => toggle_widget(node),
        WidgetKind::Slider => {
            let min = f64::from(node.f32_property(property_id::MIN_VALUE, 0.0));
            let max = f64::from(node.f32_property(property_id::MAX_VALUE, 1.0));
            // GTK requires a non-zero step (`gtk_scale_new_with_range` asserts it);
            // a STEP_VALUE of 0 means "continuous" in the DSL, so derive a small
            // increment instead of panicking.
            let step = f64::from(node.f32_property(property_id::STEP_VALUE, 0.0));
            let step = if step > 0.0 { step } else { ((max - min) / 100.0).max(0.001) };
            let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, step);
            scale.set_draw_value(false);
            scale.set_hexpand(true);
            scale.upcast()
        }
        WidgetKind::TextField => {
            let entry = gtk::Entry::new();
            if node.f32_property(property_id::IS_SECURE, 0.0) != 0.0 {
                entry.set_visibility(false);
            }
            entry.set_placeholder_text(Some(node.string_property(property_id::PROMPT).unwrap_or("")));
            entry.upcast()
        }
        WidgetKind::TextEditor => gtk::TextView::new().upcast(),
        WidgetKind::Color => color_widget(node),
        WidgetKind::Shape => shape_widget(node),
        WidgetKind::Divider => gtk::Separator::new(gtk::Orientation::Horizontal).upcast(),
        WidgetKind::ProgressView => progress_widget(node),
        WidgetKind::Gauge => {
            let level = gtk::LevelBar::new();
            level.set_min_value(f64::from(node.f32_property(property_id::MIN_VALUE, 0.0)));
            level.set_max_value(f64::from(node.f32_property(property_id::MAX_VALUE, 1.0)));
            level.set_value(f64::from(node.f32_property(property_id::VALUE, 0.0)));
            level.upcast()
        }
        WidgetKind::Stepper => {
            let min = f64::from(node.f32_property(property_id::MIN_VALUE, 0.0));
            let max = f64::from(node.f32_property(property_id::MAX_VALUE, 100.0));
            let step = f64::from(node.f32_property(property_id::STEP_VALUE, 1.0));
            let spin = gtk::SpinButton::with_range(min, max, step);
            spin.set_value(f64::from(node.f32_property(property_id::VALUE, min as f32)));
            spin.upcast()
        }
        WidgetKind::DatePicker => gtk::Calendar::new().upcast(),
        WidgetKind::Picker => picker_widget(node),
        WidgetKind::Menu => {
            let menu = gtk::MenuButton::new();
            menu.set_label(node.text.as_deref().unwrap_or(""));
            menu.upcast()
        }
        WidgetKind::ColorPicker => {
            let btn = gtk::ColorButton::new();
            btn.set_rgba(&color_rgba(node.u32_property(property_id::COLOR_VALUE, 0xFF00_0000)));
            btn.upcast()
        }
        WidgetKind::Blank => Label::new(Some("")).upcast(),
    }
}

/// Build a `TOGGLE` widget from its `TOGGLE_STYLE` token (`Switch`=0,
/// `Checkbox`=1, `Button`=2).
fn toggle_widget(node: &HostNode) -> gtk::Widget {
    match node.f32_property(property_id::TOGGLE_STYLE, 0.0).round() as u8 {
        1 => {
            let cb = gtk::CheckButton::new();
            cb.set_active(node.checked());
            cb.upcast()
        }
        2 => {
            let tb = gtk::ToggleButton::new();
            tb.set_active(node.checked());
            tb.upcast()
        }
        _ => {
            let sw = gtk::Switch::new();
            sw.set_active(node.checked());
            sw.upcast()
        }
    }
}

/// Build a `COLOR` widget: a `GtkDrawingArea` filled with the `COLOR` value.
fn color_widget(node: &HostNode) -> gtk::Widget {
    let (r, g, b, a) = unpack_color(node.u32_property(property_id::COLOR, 0xFF00_0000));
    let area = gtk::DrawingArea::new();
    area.set_draw_func(move |_, cr, w, h| {
        cr.set_source_rgba(r, g, b, a);
        cr.rectangle(0.0, 0.0, w as f64, h as f64);
        let _ = cr.fill();
    });
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.upcast()
}

/// Build a `SHAPE` widget: a `GtkDrawingArea` filling the `SHAPE_KIND` geometry
/// with the fill color.
fn shape_widget(node: &HostNode) -> gtk::Widget {
    let kind = node.f32_property(property_id::SHAPE_KIND, 0.0).round() as u8;
    let radius = f64::from(node.f32_property(property_id::BORDER_RADIUS, 8.0));
    let (r, g, b, a) = unpack_color(node.u32_property(property_id::COLOR, 0xFF00_0000));
    let area = gtk::DrawingArea::new();
    area.set_draw_func(move |_, cr, w, h| {
        let (w, h) = (w as f64, h as f64);
        cr.set_source_rgba(r, g, b, a);
        match kind {
            0 | 4 => {
                cr.arc(w / 2.0, h / 2.0, w.min(h) / 2.0, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            }
            3 => {
                let rad = w.min(h) / 2.0;
                let _ = rad;
                cr.rectangle(0.0, 0.0, w, h);
                let _ = cr.fill();
            }
            2 => {
                let _ = radius;
                cr.rectangle(0.0, 0.0, w, h);
                let _ = cr.fill();
            }
            _ => {
                cr.rectangle(0.0, 0.0, w, h);
                let _ = cr.fill();
            }
        }
    });
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.upcast()
}

/// Build a `PROGRESS_VIEW`: determinate → `GtkProgressBar`, indeterminate →
/// `GtkSpinner`.
fn progress_widget(node: &HostNode) -> gtk::Widget {
    let indeterminate = node.f32_property(property_id::IS_INDETERMINATE, 0.0) != 0.0
        || node.f32_property(property_id::PROGRESS, -1.0) < 0.0;
    if indeterminate {
        let spinner = gtk::Spinner::new();
        spinner.start();
        spinner.upcast()
    } else {
        let bar = gtk::ProgressBar::new();
        bar.set_fraction(f64::from(node.f32_property(property_id::PROGRESS, 0.0)));
        bar.upcast()
    }
}

/// Build a `PICKER` widget: a `GtkDropDown` whose options are the child texts.
fn picker_widget(node: &HostNode) -> gtk::Widget {
    let _ = node;
    let dropdown = gtk::DropDown::from_strings(&[]);
    dropdown.set_hexpand(true);
    dropdown.upcast()
}

/// A `0xAARRGGBB` color as a `gdk::RGBA`.
fn color_rgba(argb: u32) -> gtk::gdk::RGBA {
    let (r, g, b, a) = unpack_color(argb);
    gtk::gdk::RGBA::new(r as f32, g as f32, b as f32, a as f32)
}

/// Unpack a `0xAARRGGBB` color into `(r, g, b, alpha)` where `alpha` is `0..1`.
fn unpack_color(argb: u32) -> (f64, f64, f64, f64) {
    (
        f64::from((argb >> 16) & 0xFF) / 255.0,
        f64::from((argb >> 8) & 0xFF) / 255.0,
        f64::from(argb & 0xFF) / 255.0,
        f64::from((argb >> 24) & 0xFF) / 255.0,
    )
}

/// The listener bitmask a node wants: buttons listen to pointer down/move/up by
/// default; any node can request additional (or different) raw events via the
/// `EVENT_LISTENERS` property.
fn desired_listeners(node: &HostNode) -> u32 {
    let mut mask = 0u32;
    if node.component_type == component_type::BUTTON {
        mask |= listener::POINTER_DOWN | listener::POINTER_MOVE | listener::POINTER_UP;
    }
    if let Some(m) = node.properties.get(&property_id::EVENT_LISTENERS) {
        mask |= *m;
    }
    mask
}

/// Whether an inbound `VALUE` write should be applied to a value control (spec
/// EVENTS.md "In-flight interaction"): skipped while the user is dragging it.
fn should_apply_value(dragging: bool) -> bool {
    !dragging
}

/// Attach a `GestureClick` to `widget`, reporting raw `POINTER_DOWN` /
/// `POINTER_UP` events for `target`. Uses the capture phase so it observes both
/// press and release even on a widget (like a button) whose own internal
/// gesture claims the click sequence.
fn attach_pointer_gesture(
    widget: &gtk::Widget,
    target: u32,
    sink: Rc<RefCell<dyn FnMut(Event)>>,
    want_down: bool,
    want_up: bool,
) {
    let gesture = GestureClick::new();
    gesture.set_propagation_phase(PropagationPhase::Capture);
    if want_down {
        let down_sink = sink.clone();
        gesture.connect_pressed(move |_, _n, x, y| {
            down_sink.borrow_mut()(Event::PointerDown {
                target,
                x: x as f32,
                y: y as f32,
                secondary: false,
            });
        });
    }
    if want_up {
        let up_sink = sink.clone();
        gesture.connect_released(move |_, _n, x, y| {
            up_sink.borrow_mut()(Event::PointerUp {
                target,
                x: x as f32,
                y: y as f32,
                secondary: false,
            });
        });
    }
    widget.add_controller(gesture);
}

/// Attach an `EventControllerMotion` to `widget`, reporting raw `POINTER_MOVE`
/// events (hover enter/move/leave) for `target`.
fn attach_motion(widget: &gtk::Widget, target: u32, sink: Rc<RefCell<dyn FnMut(Event)>>) {
    let motion = EventControllerMotion::new();
    let move_sink = sink.clone();
    motion.connect_motion(move |_motion, x, y| {
        move_sink.borrow_mut()(Event::PointerMove {
            target,
            x: x as f32,
            y: y as f32,
            hovering: true,
            leaving: false,
        });
    });
    let enter_sink = sink.clone();
    motion.connect_enter(move |_motion, x, y| {
        enter_sink.borrow_mut()(Event::PointerMove {
            target,
            x: x as f32,
            y: y as f32,
            hovering: true,
            leaving: false,
        });
    });
    let leave_sink = sink.clone();
    motion.connect_leave(move |_motion| {
        leave_sink.borrow_mut()(Event::PointerMove {
            target,
            x: 0.0,
            y: 0.0,
            hovering: false,
            leaving: true,
        });
    });
    widget.add_controller(motion);
}

/// Attach scroll reporting to a `GtkScrolledWindow` for `target` (spec
/// EVENTS.md): `SCROLL` (the content offset in logical points via the v/h
/// Adjustments' `value_changed`) and `WHEEL` (raw wheel/trackpad deltas via an
/// `EventControllerScroll`). Gated by the `SCROLL`/`WHEEL` listener bits.
fn attach_scroll_events(
    widget: &gtk::Widget,
    target: u32,
    sink: Rc<RefCell<dyn FnMut(Event)>>,
    want_scroll: bool,
    want_wheel: bool,
) {
    if want_scroll {
        if let Some(sw) = widget.downcast_ref::<gtk::ScrolledWindow>() {
            let hadj = sw.hadjustment();
            let vadj = sw.vadjustment();
            let h_sink = sink.clone();
            let v_sink = sink.clone();
            let v_other = vadj.clone();
            hadj.connect_value_changed(move |adj| {
                h_sink.borrow_mut()(Event::Scroll {
                    target,
                    offset_x: adj.value() as f32,
                    offset_y: v_other.value() as f32,
                });
            });
            let h_other = hadj.clone();
            vadj.connect_value_changed(move |adj| {
                v_sink.borrow_mut()(Event::Scroll {
                    target,
                    offset_x: h_other.value() as f32,
                    offset_y: adj.value() as f32,
                });
            });
        }
    }
    if want_wheel {
        let scroll_ctrl = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::HORIZONTAL,
        );
        let wheel_sink = sink.clone();
        scroll_ctrl.connect_scroll(move |_ctrl, dx, dy| {
            wheel_sink.borrow_mut()(Event::Wheel {
                target,
                delta_x: dx as f32,
                delta_y: dy as f32,
            });
            glib::Propagation::Proceed
        });
        widget.add_controller(scroll_ctrl);
    }
}

/// Build a stack's native `GtkBox` from its mapped layout (orientation +
/// spacing). Padding is applied later, in `update`, so the spacing here is the
/// only stack-specific layout decision made at creation time.
fn stack_widget(node: &HostNode) -> gtk::Widget {
    let layout = layout::stack_layout(node).expect("stack component");
    let bx = GtkBox::new(layout.orientation, layout.spacing);
    bx.set_halign(Align::Fill);
    bx.set_valign(Align::Fill);
    bx.upcast()
}

/// Build an `AdwNavigationPage` for a navigation slot. In the default chrome
/// mode the destination widget is wrapped in a `AdwToolbarView` with an
/// `AdwHeaderBar`, so the page gets the native top bar and the back button
/// appears once the page is not the root. In `Custom` chrome mode
/// (`NAV_CHROME`=1, `is_custom_chrome`) the destination is the bare page child
/// — the developer owns all navigation UI, so no native chrome is added. The
/// page's tag is the `ROUTE` path — pages are reconciled by depth and tag, and
/// the native back button's pop (via `popped`) surfaces as a `NAVIGATE` request.
fn nav_page(route: &str, title: &str, child: &gtk::Widget, custom_chrome: bool) -> libadwaita::NavigationPage {
    if custom_chrome {
        return libadwaita::NavigationPage::builder()
            .title(title)
            .tag(route)
            .child(child)
            .build();
    }
    let toolbar = libadwaita::ToolbarView::new();
    let header = libadwaita::HeaderBar::new();
    header.set_show_back_button(true);
    // No window controls in the page header — the app's own content provides
    // them; only the navigation back button is native chrome.
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(false);
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(child));
    libadwaita::NavigationPage::builder()
        .title(title)
        .tag(route)
        .child(&toolbar)
        .build()
}

/// Apply a node's padding as widget margins (styling, any widget type).
fn apply_padding(widget: &gtk::Widget, node: &HostNode) {
    let e = layout::padding_from(node);
    widget.set_margin_top(e.top);
    widget.set_margin_end(e.right);
    widget.set_margin_bottom(e.bottom);
    widget.set_margin_start(e.left);
}

/// The finite points value of a `WIDTH`/`HEIGHT` property, or `None` when it is
/// absent, `FILL`, or `HUG_CONTENT` (no fixed box).
fn fixed_size(node: &HostNode, prop: u16) -> Option<i32> {
    match layout::size_hint(node.properties.get(&prop).copied()) {
        layout::SizeHint::Fixed(v) => Some(v),
        _ => None,
    }
}

/// Where content of size `(src_w, src_h)` sits inside a `(box_w, box_h)` points
/// box for a content mode: `Fit` (0) scales to fit, centered (letterboxed);
/// `Fill` (1) scales to cover and crops. Returns the target `(x, y, w, h)` in
/// box coordinates (for `Fit`, `w`/`h` are the fitted content size and `x`/`y`
/// its centered offset; for `Fill`, the crop window over the scaled content).
fn fit_rect(src_w: i32, src_h: i32, box_w: i32, box_h: i32, mode: u32) -> (i32, i32, i32, i32) {
    let sw = src_w.max(1) as f64;
    let sh = src_h.max(1) as f64;
    let bw = box_w.max(1) as f64;
    let bh = box_h.max(1) as f64;
    let scale = if mode == 1 {
        (bw / sw).max(bh / sh) // cover: fill the box
    } else {
        (bw / sw).min(bh / sh) // fit: fit within the box
    };
    let tw = (sw * scale).round() as i32;
    let th = (sh * scale).round() as i32;
    let x = (box_w - tw) / 2;
    let y = (box_h - th) / 2;
    (x, y, tw, th)
}

/// Decode a fixed-size image into a `box_w`×`box_h` points box: `Fit` (0)
/// scales to fit and centers it on a transparent canvas (letterbox); `Fill` (1)
/// scales to cover and crops to the box. The box-sized pixbuf makes
/// `GtkPicture`'s natural size equal the requested box (logical points),
/// matching the web/SwiftUI. Returns `None` on decode/scale failure.
fn scale_image_to_box(path: &str, box_w: i32, box_h: i32, mode: u32) -> Option<gdk_pixbuf::Pixbuf> {
    use gdk_pixbuf::{Colorspace, InterpType, Pixbuf};
    let src = Pixbuf::from_file(path).ok()?;
    if box_w <= 0 || box_h <= 0 {
        return Some(src);
    }
    let (x, y, tw, th) = fit_rect(src.width(), src.height(), box_w, box_h, mode);
    let scaled = src
        .scale_simple(tw.max(1), th.max(1), InterpType::Bilinear)?;
    if mode == 1 {
        // Cover: crop the box-sized region from the center of the scaled content.
        Some(scaled.new_subpixbuf(
            (tw - box_w) / 2,
            (th - box_h) / 2,
            box_w,
            box_h,
        ))
    } else {
        // Fit: place the scaled content centered on a box-sized transparent canvas.
        let canvas = Pixbuf::new(Colorspace::Rgb, true, 8, box_w, box_h)?;
        canvas.fill(0);
        scaled.composite(
            &canvas,
            x,
            y,
            tw,
            th,
            0.0,
            0.0,
            1.0,
            1.0,
            InterpType::Bilinear,
            255,
        );
        Some(canvas)
    }
}

/// Apply the directly-mappable style properties to any widget: visibility,
/// opacity, size hints, content margins, plus CSS-backed decoration
/// (background, border, font family/weight).
fn apply_style(widget: &gtk::Widget, node: &HostNode) {
    if let Some(bits) = node.properties.get(&property_id::VISIBLE) {
        widget.set_visible(*bits != 0);
    }
    if let Some(bits) = node.properties.get(&property_id::OPACITY) {
        widget.set_opacity(f64::from(f32::from_bits(*bits)));
    }
    // CLIPS_TO_BOUNDS → native overflow clipping (SwiftUI `.clipped()` parity,
    // spec LAYOUT.md / PRIMITIVES.md: a Fixed box constrains layout but only
    // clips when this property is set).
    if let Some(bits) = node.properties.get(&property_id::CLIPS_TO_BOUNDS) {
        widget.set_overflow(if *bits != 0 {
            gtk::Overflow::Hidden
        } else {
            gtk::Overflow::Visible
        });
    }
    let w = node.properties.get(&property_id::WIDTH).copied();
    let h = node.properties.get(&property_id::HEIGHT).copied();
    let sw = layout::size_hint(w);
    let sh = layout::size_hint(h);
    // FILL (-1.0) means "expand to available space": grow on the axis and align
    // the widget into it (SwiftUI `maxWidth/maxHeight: .infinity`). A finite
    // value becomes a size request; HUG_CONTENT / absence leaves the natural size.
    // A present-but-not-FILL axis resets a previous expansion so updates are
    // idempotent; an absent axis is left untouched (preserves widget defaults
    // such as Spacer's built-in expand).
    if let layout::SizeHint::Fill = sw {
        widget.set_hexpand(true);
        widget.set_halign(Align::Fill);
    } else if w.is_some() {
        widget.set_hexpand(false);
    }
    if let layout::SizeHint::Fill = sh {
        widget.set_vexpand(true);
        widget.set_valign(Align::Fill);
    } else if h.is_some() {
        widget.set_vexpand(false);
    }
    if w.is_some() || h.is_some() {
        widget.set_size_request(
            match sw {
                layout::SizeHint::Fixed(v) => v,
                _ => -1,
            },
            match sh {
                layout::SizeHint::Fixed(v) => v,
                _ => -1,
            },
        );
    }
    // CONTENT_MARGINS is folded into the padding margins by `apply_padding` as
    // the lowest-precedence base (per-edge PADDING_* > PADDING > CONTENT_MARGINS,
    // spec PRIMITIVES.md §stack layout model) — it must NOT be applied here,
    // or it would override the higher-precedence PADDING margins.

    let css = style_css(node);
    if !css.is_empty() {
        widget.set_widget_name(&format!("pathland-{}", node.id));
        let provider = gtk::CssProvider::new();
        let _ = provider.load_from_data(&format!("#pathland-{} {{ {css} }}", node.id));
        widget
            .style_context()
            .add_provider(&provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

/// The renderer-owned default typography scale for a `TEXT_STYLE` code
/// (spec/MODIFIERS.md §2): `(size_pt, weight_100_900)`. The renderer owns these
/// values; explicit `FONT_SIZE`/`FONT_WEIGHT` override them. `None` for an
/// unknown code (forward compatibility).
fn text_style_scale(code: u8) -> Option<(f32, f32)> {
    Some(match code {
        0 => (34.0, 700.0),  // LargeTitle
        1 => (28.0, 700.0),  // Title
        2 => (22.0, 700.0),  // Title2
        3 => (20.0, 600.0),  // Title3
        4 => (17.0, 600.0),  // Headline
        5 => (15.0, 400.0),  // Subheadline
        6 => (15.0, 400.0),  // Body
        7 => (14.0, 400.0),  // Callout
        8 => (13.0, 400.0),  // Footnote
        9 => (12.0, 400.0),  // Caption
        10 => (11.0, 400.0), // Caption2
        _ => return None,
    })
}

/// A generic UI family for a `FONT_DESIGN` code (Default → the platform UI
/// font, i.e. no override).
fn font_design_family(code: u8) -> Option<&'static str> {
    match code {
        1 => Some("serif"),
        2 => Some("sans-serif"),
        3 => Some("monospace"),
        _ => None,
    }
}

/// Map a numeric `FONT_WEIGHT` (100–900) onto the nearest Pango weight.
fn pango_weight(weight: f32) -> pango::Weight {
    match weight as i32 {
        ..=150 => pango::Weight::Thin,
        151..=250 => pango::Weight::Ultralight,
        251..=350 => pango::Weight::Light,
        351..=450 => pango::Weight::Normal,
        451..=550 => pango::Weight::Medium,
        551..=650 => pango::Weight::Semibold,
        651..=750 => pango::Weight::Bold,
        751..=850 => pango::Weight::Ultrabold,
        _ => pango::Weight::Heavy,
    }
}

/// This renderer's canonical `ICON_NAME` → Adwaita/freedesktop icon-theme map.
/// The canonical vocabulary is the protocol (`pathland_core::icon`, spec/ICONS.md)
/// but this mapping is **renderer-owned** — the GTK renderer decides which native
/// glyph each name renders (`None` → [`gtk_icon_fallback`]).
fn gtk_icon_name(name: &str) -> Option<&'static str> {
    Some(match name {
        pathland_core::icon::HOME => "go-home-symbolic",
        pathland_core::icon::SETTINGS => "preferences-system-symbolic",
        pathland_core::icon::SEARCH => "system-search-symbolic",
        pathland_core::icon::MENU => "open-menu-symbolic",
        pathland_core::icon::CLOSE => "window-close-symbolic",
        pathland_core::icon::CLOUD => "weather-overcast-symbolic",
        pathland_core::icon::CHEVRON_LEFT => "go-previous-symbolic",
        pathland_core::icon::CHEVRON_RIGHT => "go-next-symbolic",
        pathland_core::icon::CHEVRON_UP => "go-up-symbolic",
        pathland_core::icon::CHEVRON_DOWN => "go-down-symbolic",
        pathland_core::icon::ARROW_LEFT => "go-previous-symbolic",
        pathland_core::icon::ARROW_RIGHT => "go-next-symbolic",
        pathland_core::icon::ADD => "list-add-symbolic",
        pathland_core::icon::REMOVE => "list-remove-symbolic",
        pathland_core::icon::CHECK => "object-select-symbolic",
        pathland_core::icon::EDIT => "document-edit-symbolic",
        pathland_core::icon::DELETE => "edit-delete-symbolic",
        pathland_core::icon::SAVE => "document-save-symbolic",
        pathland_core::icon::SHARE => "emblem-shared-symbolic",
        pathland_core::icon::DOWNLOAD => "folder-download-symbolic",
        pathland_core::icon::UPLOAD => "folder-upload-symbolic",
        pathland_core::icon::REFRESH => "view-refresh-symbolic",
        pathland_core::icon::PLAY => "media-playback-start-symbolic",
        pathland_core::icon::PAUSE => "media-playback-pause-symbolic",
        pathland_core::icon::STOP => "media-playback-stop-symbolic",
        pathland_core::icon::SKIP_BACK => "media-skip-backward-symbolic",
        pathland_core::icon::SKIP_FORWARD => "media-skip-forward-symbolic",
        pathland_core::icon::VOLUME => "audio-volume-high-symbolic",
        pathland_core::icon::VOLUME_MUTE => "audio-volume-muted-symbolic",
        pathland_core::icon::SHUFFLE => "media-playlist-shuffle-symbolic",
        pathland_core::icon::REPEAT => "media-playlist-repeat-symbolic",
        pathland_core::icon::INFO => "dialog-information-symbolic",
        pathland_core::icon::WARNING => "dialog-warning-symbolic",
        pathland_core::icon::ERROR => "dialog-error-symbolic",
        pathland_core::icon::SUCCESS => "emblem-ok-symbolic",
        pathland_core::icon::HEART => "emblem-favorite-symbolic",
        pathland_core::icon::STAR => "non-starred-symbolic",
        pathland_core::icon::SUN => "weather-clear-symbolic",
        pathland_core::icon::MOON => "weather-clear-night-symbolic",
        pathland_core::icon::USER => "avatar-default-symbolic",
        pathland_core::icon::USERS => "system-users-symbolic",
        pathland_core::icon::LOCK => "changes-prevent-symbolic",
        pathland_core::icon::LOGOUT => "system-log-out-symbolic",
        pathland_core::icon::BELL => "preferences-system-notifications-symbolic",
        pathland_core::icon::FOLDER => "folder-symbolic",
        pathland_core::icon::FILE => "text-x-generic-symbolic",
        pathland_core::icon::IMAGE => "image-x-generic-symbolic",
        pathland_core::icon::MUSIC => "audio-x-generic-symbolic",
        pathland_core::icon::GRID => "view-grid-symbolic",
        pathland_core::icon::LIST => "view-list-symbolic",
        pathland_core::icon::FILTER => "view-filter-symbolic",
        _ => return None,
    })
}

/// The GTK icon-theme fallback for an unknown/extension icon name.
fn gtk_icon_fallback() -> &'static str {
    "image-missing"
}

/// CSS decoration (background, border, font family) for a node, keyed by its
/// widget name (set in [`apply_style`]).
fn style_css(node: &HostNode) -> String {
    let mut css = String::new();
    // Text color / size are emitted as CSS so they CASCADE to a control's content
    // (e.g. `.foregroundStyle`/`.fontSize` on a composite Button/container reaches
    // its child labels — SwiftUI environment semantics, spec DSL.md §5.7). On a
    // TEXT node the Pango attributes from `apply_text_style` take precedence.
    if let Some(bits) = node.properties.get(&property_id::COLOR) {
        let (r, g, b, a) = unpack_color(*bits);
        css.push_str(&format!(
            "color:rgba({:.0},{:.0},{:.0},{:.3});",
            r * 255.0,
            g * 255.0,
            b * 255.0,
            a
        ));
    }
    if let Some(bits) = node.properties.get(&property_id::TEXT_STYLE) {
        if let Some((size, weight)) = text_style_scale(f32::from_bits(*bits) as u8) {
            // Predefined typography first; explicit FONT_SIZE/FONT_WEIGHT below
            // override (raw modifiers layer on top).
            css.push_str(&format!("font-size:{size}px;font-weight:{weight};"));
        }
    }
    if let Some(bits) = node.properties.get(&property_id::FONT_SIZE) {
        let v = f32::from_bits(*bits);
        if v > 0.0 {
            css.push_str(&format!("font-size:{v}px;"));
        }
    }
    if let Some(bits) = node.properties.get(&property_id::BACKGROUND_COLOR) {
        let (r, g, b, a) = unpack_color(*bits);
        css.push_str(&format!(
            "background-color:rgba({:.0},{:.0},{:.0},{:.3});",
            r * 255.0,
            g * 255.0,
            b * 255.0,
            a
        ));
    }
    if let Some(bits) = node.properties.get(&property_id::BORDER_WIDTH) {
        let w = f32::from_bits(*bits);
        let (r, g, b, a) = unpack_color(node.u32_property(property_id::BORDER_COLOR, 0xFF00_0000));
        css.push_str(&format!(
            "border:{w}px solid rgba({:.0},{:.0},{:.0},{:.3});",
            r * 255.0,
            g * 255.0,
            b * 255.0,
            a
        ));
    }
    if let Some(bits) = node.properties.get(&property_id::BORDER_RADIUS) {
        let r = f32::from_bits(*bits);
        if r != 0.0 {
            css.push_str(&format!("border-radius:{r}px;"));
        }
    }
    if let Some(bits) = node.properties.get(&property_id::FONT_DESIGN) {
        if let Some(family) = font_design_family(f32::from_bits(*bits) as u8) {
            css.push_str(&format!("font-family:{family};"));
        }
    }
    if let Some(family) = node.string_property(property_id::FONT_FAMILY) {
        css.push_str(&format!("font-family:'{}';", family.replace('\'', "\\'")));
    }
    if let Some(bits) = node.properties.get(&property_id::FONT_WEIGHT) {
        let w = f32::from_bits(*bits);
        if w > 0.0 {
            css.push_str(&format!("font-weight:{w};"));
        }
    }
    css
}

/// Apply color/font-size/font-weight/design text style from properties via
/// Pango attributes. A predefined `TEXT_STYLE` supplies the default size/weight;
/// explicit `FONT_SIZE`/`FONT_WEIGHT` override it (raw modifiers layer on top).
fn apply_text_style(label: &Label, node: &HostNode) {
    // Rich text uses Pango **markup** (not an `AttrList`): pango 0.20 has no
    // link attribute, and markup gives us `<a href>` plus nested spans for the
    // style runs. Plain text keeps the existing `AttrList` path.
    if let Some(markup) = attributed_markup(node) {
        label.set_attributes(None);
        label.set_markup(&markup);
        apply_text_layout(label, node);
        return;
    }

    let attrs = pango::AttrList::new();
    let style = node
        .properties
        .get(&property_id::TEXT_STYLE)
        .map(|b| f32::from_bits(*b) as u8);
    let style_scale = style.and_then(text_style_scale);
    let size = node
        .properties
        .get(&property_id::FONT_SIZE)
        .map(|b| f32::from_bits(*b))
        .filter(|v| *v > 0.0)
        .or_else(|| style_scale.map(|(s, _)| s));
    let weight = node
        .properties
        .get(&property_id::FONT_WEIGHT)
        .map(|b| f32::from_bits(*b))
        .filter(|v| *v > 0.0)
        .or_else(|| style_scale.map(|(_, w)| w));
    let design_family = node
        .properties
        .get(&property_id::FONT_DESIGN)
        .map(|b| f32::from_bits(*b) as u8)
        .and_then(font_design_family);
    let family = node
        .string_property(property_id::FONT_FAMILY)
        .or(design_family);
    if size.is_some() || weight.is_some() || family.is_some() {
        let mut desc = pango::FontDescription::new();
        if let Some(size) = size {
            desc.set_size((size.max(0.0) as i32) * pango::SCALE);
        }
        if let Some(weight) = weight {
            desc.set_weight(pango_weight(weight));
        }
        if let Some(family) = family {
            desc.set_family(family);
        }
        attrs.insert(pango::AttrFontDesc::new(&desc));
    }
    if let Some(color) = node.properties.get(&property_id::COLOR) {
        let c = *color;
        let red = (((c >> 16) & 0xFF) as u16) * 257;
        let green = (((c >> 8) & 0xFF) as u16) * 257;
        let blue = ((c & 0xFF) as u16) * 257;
        let mut fg = pango::AttrColor::new_foreground(red, green, blue);
        fg.set_start_index(0);
        fg.set_end_index(u32::MAX);
        attrs.insert(fg);
    }
    label.set_attributes(Some(&attrs));
    apply_text_layout(label, node);
}

/// Content fitting (spec LAYOUT.md): a Fixed `WIDTH` wraps the text within the
/// box; `LINE_LIMIT` clamps the line count and truncates with an ellipsis whose
/// position follows `TRUNCATION_MODE` (Tail default). A `TRUNCATION_MODE` alone
/// has no observable effect (SwiftUI-aligned).
fn apply_text_layout(label: &Label, node: &HostNode) {
    let fixed_width = fixed_size(node, property_id::WIDTH).is_some();
    let line_limit = node.properties.get(&property_id::LINE_LIMIT).copied();
    let trunc = node
        .properties
        .get(&property_id::TRUNCATION_MODE)
        .map(|b| f32::from_bits(*b) as u8);
    if fixed_width || line_limit.is_some_and(|n| n > 0) {
        label.set_wrap(true);
        label.set_wrap_mode(pango::WrapMode::WordChar);
    }
    if let Some(n) = line_limit {
        if n > 0 {
            label.set_lines(n as i32);
            label.set_ellipsize(
                trunc
                    .map(layout::ellipsize_from)
                    .unwrap_or(pango::EllipsizeMode::End),
            );
        }
    }
}

/// Build Pango markup for an attributed-text node: base node styles as an outer
/// span, then one span per non-overlapping segment, with `<a href>` for links.
/// Returns `None` for plain text (the `AttrList` path owns it).
fn attributed_markup(node: &HostNode) -> Option<String> {
    let attributed = node.attributed.as_ref()?;
    let base = node_markup_attrs(node);
    let mut out = String::new();
    if !base.is_empty() {
        out.push_str("<span ");
        out.push_str(&base);
        out.push('>');
    }
    for segment in attributed.segments() {
        let text = &attributed.text()[segment.start as usize..segment.end as usize];
        let body = escape_pango(text);
        let attrs = run_markup_attrs(&segment.attributes);
        let body = if attrs.is_empty() {
            body
        } else {
            format!("<span {attrs}>{body}</span>")
        };
        let body = match segment.link {
            Some(url) => format!("<a href=\"{}\">{body}</a>", escape_pango_attr(url)),
            None => body,
        };
        out.push_str(&body);
    }
    if !base.is_empty() {
        out.push_str("</span>");
    }
    Some(out)
}

/// The node-level text-format properties as Pango markup attributes.
fn node_markup_attrs(node: &HostNode) -> String {
    let mut parts = Vec::new();
    if let Some(v) = node.properties.get(&property_id::FONT_SIZE) {
        let size = f32::from_bits(*v);
        if size > 0.0 {
            parts.push(format!("size=\"{size}pt\""));
        }
    }
    if let Some(v) = node.properties.get(&property_id::FONT_WEIGHT) {
        let weight = f32::from_bits(*v);
        if weight > 0.0 {
            parts.push(format!("weight=\"{weight}\""));
        }
    }
    if let Some(v) = node.properties.get(&property_id::FONT_STYLE) {
        if f32::from_bits(*v) as u8 == 1 {
            parts.push("style=\"italic\"".to_string());
        }
    }
    if let Some(family) = node.string_property(property_id::FONT_FAMILY) {
        parts.push(format!("font_family=\"{}\"", escape_pango_attr(family)));
    } else if let Some(v) = node.properties.get(&property_id::FONT_DESIGN) {
        if let Some(family) = font_design_family(f32::from_bits(*v) as u8) {
            parts.push(format!("font_family=\"{family}\""));
        }
    }
    if let Some(v) = node.properties.get(&property_id::COLOR) {
        let c = *v;
        parts.push(format!(
            "foreground=\"#{:02x}{:02x}{:02x}\"",
            (c >> 16) & 0xFF,
            (c >> 8) & 0xFF,
            c & 0xFF
        ));
    }
    if node.u32_property(property_id::UNDERLINE, 0) != 0 {
        parts.push("underline=\"single\"".to_string());
    }
    if node.u32_property(property_id::STRIKETHROUGH, 0) != 0 {
        parts.push("strikethrough=\"true\"".to_string());
    }
    parts.join(" ")
}

/// The v1 run attributes as Pango markup attributes.
fn run_markup_attrs(attributes: &[pathland_core::TextAttribute]) -> String {
    let mut parts = Vec::new();
    for attr in attributes {
        match attr.property {
            property_id::FONT_SIZE => {
                let size = f32::from_bits(attr.value);
                if size > 0.0 {
                    parts.push(format!("size=\"{size}pt\""));
                }
            }
            property_id::FONT_WEIGHT => {
                let weight = f32::from_bits(attr.value);
                if weight > 0.0 {
                    parts.push(format!("weight=\"{weight}\""));
                }
            }
            property_id::FONT_STYLE => {
                if f32::from_bits(attr.value) as u8 == 1 {
                    parts.push("style=\"italic\"".to_string());
                }
            }
            property_id::FONT_DESIGN => {
                if let Some(family) = font_design_family(f32::from_bits(attr.value) as u8) {
                    parts.push(format!("font_family=\"{family}\""));
                }
            }
            property_id::COLOR => {
                let c = attr.value;
                parts.push(format!(
                    "foreground=\"#{:02x}{:02x}{:02x}\"",
                    (c >> 16) & 0xFF,
                    (c >> 8) & 0xFF,
                    c & 0xFF
                ));
            }
            property_id::UNDERLINE => {
                if attr.value != 0 {
                    parts.push("underline=\"single\"".to_string());
                }
            }
            property_id::STRIKETHROUGH => {
                if attr.value != 0 {
                    parts.push("strikethrough=\"true\"".to_string());
                }
            }
            _ => {}
        }
    }
    parts.join(" ")
}

fn escape_pango(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_pango_attr(value: &str) -> String {
    escape_pango(value).replace('"', "&quot;")
}

/// Run the GTK renderer over a shared ring, pumping frames in and waking the
/// host on raw-input events.
///
/// `on_event` is invoked (on the GTK main thread) with the shared ring whenever
/// the renderer wrote a raw input; the app drains the ring's event queue itself
/// (`RingTransport::drain_events`) and may re-emit a new frame.
///
/// Passes the process's real program args to GTK (a native Rust binary's args
/// are just its program name — safe for GTK to parse).
pub fn run<F>(app_id: &str, title: &str, ring: Rc<RefCell<RingTransport>>, on_event: F)
where
    F: FnMut(Rc<RefCell<RingTransport>>) + 'static,
{
    let args: Vec<String> = std::env::args().collect();
    let args: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_with_pump(app_id, title, ring, &args, on_event);
}

/// Generic [`run`] over any [`Pump`] (e.g. a `pathland-view-native` host handle).
///
/// `args` is passed verbatim to `g_application_run`. Embedding hosts must pass
/// an argv that is NOT their own process command line when that command line
/// carries foreign options (e.g. the JVM's `-cp`/`-D` flags).
pub fn run_with_pump<P, F>(
    app_id: &str,
    title: &str,
    pump: Rc<RefCell<P>>,
    args: &[&str],
    on_event: F,
) where
    P: Pump + 'static,
    F: FnMut(Rc<RefCell<P>>) + 'static,
{
    run_with_pump_sized(app_id, title, pump, args, on_event, 420, 220);
}

/// [`run_with_pump`] with an explicit default window size (embedding hosts that
/// know the UI needs more room, e.g. a master-detail layout, pass their own).
pub fn run_with_pump_sized<P, F>(
    app_id: &str,
    title: &str,
    pump: Rc<RefCell<P>>,
    args: &[&str],
    on_event: F,
    default_width: i32,
    default_height: i32,
) where
    P: Pump + 'static,
    F: FnMut(Rc<RefCell<P>>) + 'static,
{
    let app_id = app_id.to_string();
    let title = title.to_string();
    let on_event = Rc::new(RefCell::new(on_event));

    let app = gtk::Application::builder().application_id(&app_id).build();

    app.connect_activate(move |app| {
        let fallback_title = title.clone();
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title(&title)
            .default_width(default_width)
            .default_height(default_height)
            .build();

        let renderer = Rc::new(RefCell::new(GtkRenderer::new()));

        // Color-scheme detection (spec/TOKENS.md): the renderer derives the
        // effective scheme from the native GTK variant and re-resolves design
        // tokens when it changes. Scheme is NEVER carried by the protocol.
        if let Some(settings) = gtk::Settings::default() {
            let renderer_for_scheme = renderer.clone();
            settings.connect_gtk_application_prefer_dark_theme_notify(move |settings| {
                renderer_for_scheme
                    .borrow_mut()
                    .set_scheme(tokens::scheme_from_settings(settings));
            });
            renderer
                .borrow_mut()
                .set_scheme(tokens::scheme_from_settings(&settings));
        }

        // Native inputs are written as EVENT opcodes into the pump (host → guest);
        // the host is then woken to drain the event ring itself.
        //
        // `emit` is the shared path for every raw input the renderer reports —
        // pointer/control events from the sink below, and platform back /
        // Escape-key navigation from the window-level key controller.
        //
        // A frame apply borrows the pump zero-copy (the batch aliases the shared
        // ring). Applying a value-bearing control's *programmatic* value
        // (e.g. `GtkScale::set_value`) fires its connected GTK signal
        // synchronously, re-entering `emit` while the pump is borrowed. Such
        // events are deferred to the idle pump (flushed before the next frame),
        // which also avoids a control echo loop when the host writes the same
        // value back.
        let pending: Rc<RefCell<Vec<Event>>> = Rc::new(RefCell::new(Vec::new()));
        let emit = {
            let pump = pump.clone();
            let wake = on_event.clone();
            let pending = pending.clone();
            move |ev: Event| match pump.try_borrow_mut() {
                Ok(mut p) => {
                    let _ = p.send_input(&ev);
                    drop(p);
                    wake.borrow_mut()(pump.clone());
                }
                Err(_) => {
                    pending.borrow_mut().push(ev);
                }
            }
        };
        {
            let emit_for_sink = emit.clone();
            let sink: Rc<RefCell<dyn FnMut(Event)>> =
                Rc::new(RefCell::new(move |ev: Event| emit_for_sink(ev)));
            renderer.borrow_mut().set_event_sink(sink);

            // Platform back: Escape (and BackSpace when no text entry has focus)
            // is a native back request → `Event::Navigate { url: None }`. NAVIGATE
            // is global (never node-keyed), so it is attached once at the window
            // level, in the capture phase so it fires even when a child widget
            // holds focus. BackSpace is only mapped when the focused widget is
            // not a text input, so it never swallows text editing.
            let emit_for_key = emit.clone();
            let window_for_key = window.clone();
            let key = EventControllerKey::new();
            key.set_propagation_phase(PropagationPhase::Capture);
            key.connect_key_pressed(move |_key, keyval, _code, _state| {
                let keyval = keyval.into_glib();
                let is_escape = keyval == gtk::gdk::ffi::GDK_KEY_Escape as u32;
                let is_backspace = keyval == gtk::gdk::ffi::GDK_KEY_BackSpace as u32
                    && !window_has_text_focus(&window_for_key);
                if is_escape || is_backspace {
                    emit_for_key(Event::Navigate { url: None });
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            window.add_controller(key);
        }

        // Initial render + window root. Deferred control signals from the mount
        // apply are flushed before the idle pump takes over.
        pump_once(&renderer, &pump);
        sync_window_metadata(&renderer, &window, &fallback_title);
        flush_pending(&pump, &pending, &on_event);
        let root = renderer.borrow().root_widget();
        if let Some(root) = root {
            window.set_child(Some(&root));
        }
        window.present();

        // Idle pump: flush any deferred (re-entrant) events, then apply pending
        // frames to the renderer. Events are drained by the host (woken from the
        // sink above), not here.
        let idle_renderer = renderer.clone();
        let idle_pump = pump.clone();
        let idle_pending = pending.clone();
        let idle_wake = on_event.clone();
        let idle_window = window.clone();
        let idle_title = fallback_title.clone();
        glib::idle_add_local(move || {
            flush_pending(&idle_pump, &idle_pending, &idle_wake);
            pump_once(&idle_renderer, &idle_pump);
            sync_window_metadata(&idle_renderer, &idle_window, &idle_title);
            glib::ControlFlow::Continue
        });
    });

    // Run the GTK main loop with the caller-provided argv.
    app.run_with_args(args);
}

/// Apply the decoded window/surface metadata to the GTK window chrome: title
/// (falling back to the run-time default when unset) and the accessible
/// description. Locale has no GTK window affordance.
fn sync_window_metadata(
    renderer: &Rc<RefCell<GtkRenderer>>,
    window: &gtk::ApplicationWindow,
    fallback_title: &str,
) {
    let (title, description) = {
        let renderer = renderer.borrow();
        let metadata = renderer.window_metadata();
        (metadata.title.clone(), metadata.description.clone())
    };
    window.set_title(Some(title.as_deref().unwrap_or(fallback_title)));
    if let Some(description) = description.as_deref() {
        window.update_property(&[gtk::accessible::Property::Description(description)]);
    }
}

/// Whether a text input currently holds keyboard focus, so backspace is not
/// misread as a platform-back navigation while the user is editing text.
fn window_has_text_focus(window: &impl IsA<gtk::Window>) -> bool {
    let focused: Option<gtk::Widget> = window
        .upcast_ref::<gtk::Window>()
        .property::<Option<gtk::Widget>>("focus-widget");
    focused.map_or(false, |w| w.is::<gtk::Entry>() || w.is::<gtk::TextView>())
}

/// Flush events deferred during a frame apply (re-entrant control signals) into
/// the pump and wake the host. Runs between frames, so the pump is free.
fn flush_pending<P, F>(
    pump: &Rc<RefCell<P>>,
    pending: &Rc<RefCell<Vec<Event>>>,
    wake: &Rc<RefCell<F>>,
) where
    P: Pump,
    F: FnMut(Rc<RefCell<P>>),
{
    if pending.borrow().is_empty() {
        return;
    }
    let events = std::mem::take(&mut *pending.borrow_mut());
    let mut p = pump.borrow_mut();
    for ev in events {
        let _ = p.send_input(&ev);
    }
    drop(p);
    wake.borrow_mut()(pump.clone());
}

/// Apply pending frames to the renderer. (Events flow the other way: the
/// renderer writes them; the host drains them — see [`Pump`].)
fn pump_once<P>(renderer: &Rc<RefCell<GtkRenderer>>, pump: &Rc<RefCell<P>>)
where
    P: Pump,
{
    loop {
        let mut pump_ref = pump.borrow_mut();
        match pump_ref.next_frame() {
            Ok(Some(batch)) => {
                let frame = batch.frame();
                renderer.borrow_mut().apply_frame(frame);
            }
            _ => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pathland_engine::Engine;
    use pathland_core::tokens::Scheme;
    use pathland_core::{init_memory, property_id, size, value_type, Guest, Host, MemoryLayout};
    use pathland_view::{assign_ids, text, vstack, Configurable, ForegroundStyle, View, ViewExt};

    #[test]
    fn size_hint_maps_width_height_sentinels() {
        assert_eq!(layout::size_hint(None), layout::SizeHint::None);
        assert_eq!(
            layout::size_hint(Some(size::FILL.to_bits())),
            layout::SizeHint::Fill
        );
        assert_eq!(
            layout::size_hint(Some(24.0f32.to_bits())),
            layout::SizeHint::Fixed(24)
        );
        // HUG_CONTENT (-2.0), zero, and non-finite values are natural size.
        assert_eq!(
            layout::size_hint(Some(size::HUG_CONTENT.to_bits())),
            layout::SizeHint::None
        );
        assert_eq!(layout::size_hint(Some(0.0f32.to_bits())), layout::SizeHint::None);
        assert_eq!(
            layout::size_hint(Some(f32::INFINITY.to_bits())),
            layout::SizeHint::None
        );
    }

    #[test]
    fn fit_rect_matches_object_fit_semantics() {
        // A 600x600 source in a 36x36 box → fills the box exactly.
        assert_eq!(fit_rect(600, 600, 36, 36, 0), (0, 0, 36, 36));
        // A 600x400 (3:2) source in a 36x36 box → fits by width, centered y.
        assert_eq!(fit_rect(600, 400, 36, 36, 0), (0, 6, 36, 24));
        // Fit scales up small sources too.
        assert_eq!(fit_rect(20, 10, 36, 36, 0), (0, 9, 36, 18));
        // Fill (cover): scale to cover the box; the scaled content extends past it
        // (negative centering offsets; the crop window is derived from w/h).
        assert_eq!(fit_rect(600, 400, 36, 36, 1), (-9, 0, 54, 36));
        assert_eq!(fit_rect(400, 600, 36, 36, 1), (0, -9, 36, 54));
    }

    #[test]
    fn scale_image_to_box_produces_a_points_sized_pixbuf() {
        use gdk_pixbuf::{Colorspace, Pixbuf};
        // A real 600x400 source, saved as PNG, then scaled into a 36x36 box:
        // both Fit and Fill must yield a 36x36 pixbuf (GtkPicture's natural size
        // then equals the requested points box).
        let src = Pixbuf::new(Colorspace::Rgb, false, 8, 600, 400).unwrap();
        src.fill(0x00FF0000); // red
        let path = std::env::temp_dir().join("pathland-scale-test.png");
        src.savev(&path, "png", &[]).unwrap();
        let fit = scale_image_to_box(path.to_str().unwrap(), 36, 36, 0).unwrap();
        assert_eq!((fit.width(), fit.height()), (36, 36));
        let cover = scale_image_to_box(path.to_str().unwrap(), 36, 36, 1).unwrap();
        assert_eq!((cover.width(), cover.height()), (36, 36));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn render_tree_decodes_a_frame() {
        // Build a tree, emit into a ring, decode via RenderTree (the renderer's
        // underlying store) without touching GTK.
        let layout = MemoryLayout::default();
        let mut mem = vec![0u8; layout.total_bytes()];
        init_memory(&mut mem, &layout);

        let mut root = vstack![text("ab"), text("cd")]
            .with(|v| {
                v.spacing(4.0);
            })
            .build();
        assign_ids(&mut root, &mut 1);

        let mut engine = Engine::new();
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            engine.emit(&root, &mut guest).unwrap();
            guest.end_frame();
        }

        let mut host = pathland_core::Host::new(&mut mem, &layout);
        let frames = host.frames();
        let mut tree = RenderTree::default();
        tree.apply_frame(&frames[0]);
        assert_eq!(tree.nodes.len(), 3);
        assert_eq!(tree.node(1).unwrap().component_type, component_type::VSTACK);
    }

    #[test]
    fn design_token_property_ref_resolves_against_concrete_defaults() {
        let layout = MemoryLayout::default();
        let mut mem = vec![0u8; layout.total_bytes()];
        init_memory(&mut mem, &layout);

        let mut root = text("x")
            .modifiers(ForegroundStyle(pathland_view::Color::token("color.primary")))
            .build();
        assign_ids(&mut root, &mut 1);

        let mut engine = Engine::new();
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            engine.emit(&root, &mut guest).unwrap();
            guest.end_frame();
        }

        let mut host = Host::new(&mut mem, &layout);
        let mut tree = RenderTree::default();
        tree.apply_frame(&host.frames()[0]);
        assert_eq!(
            tree.node(1).unwrap().properties.get(&property_id::COLOR).copied(),
            Some(0xFF_2563EB),
            "color.primary concrete light default"
        );
    }

    #[test]
    fn design_token_override_and_scheme_change_re_resolve() {
        let layout = MemoryLayout::default();
        let mut mem = vec![0u8; layout.total_bytes()];
        init_memory(&mut mem, &layout);

        let mut root = text("x")
            .modifiers(ForegroundStyle(pathland_view::Color::token("color.primary")))
            .build();
        assign_ids(&mut root, &mut 1);
        let mut engine = Engine::new();
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            engine.emit(&root, &mut guest).unwrap();
            guest.end_frame();
        }
        let mut host = Host::new(&mut mem, &layout);
        let mut tree = RenderTree::default();
        tree.apply_frame(&host.frames()[0]);

        // Base override wins (light).
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            guest
                .set_design_token("color.primary", value_type::COLOR, 0xFF_123456)
                .unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            tree.apply_frame(&host.frames()[0]);
        }
        assert_eq!(
            tree.node(1).unwrap().properties.get(&property_id::COLOR).copied(),
            Some(0xFF_123456),
            "base override wins (light)"
        );

        // Dark scheme: the base override falls through when the dark layer is empty.
        tree.set_scheme(Scheme::Dark);
        assert_eq!(
            tree.node(1).unwrap().properties.get(&property_id::COLOR).copied(),
            Some(0xFF_123456),
            "base override falls through when the dark layer is empty"
        );

        // A dark.* override wins under the dark scheme.
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            guest
                .set_design_token("dark.color.primary", value_type::COLOR, 0xFF_ABCDEF)
                .unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            tree.apply_frame(&host.frames()[0]);
        }
        assert_eq!(
            tree.node(1).unwrap().properties.get(&property_id::COLOR).copied(),
            Some(0xFF_ABCDEF),
            "dark.* override wins under dark"
        );

        // Back to light: the base override wins again.
        tree.set_scheme(Scheme::Light);
        assert_eq!(
            tree.node(1).unwrap().properties.get(&property_id::COLOR).copied(),
            Some(0xFF_123456),
            "base override wins again under light"
        );
    }

    #[test]
    fn meta_scheme_override_and_theme_reset_re_resolve() {
        let layout = MemoryLayout::default();
        let mut mem = vec![0u8; layout.total_bytes()];
        init_memory(&mut mem, &layout);

        let mut root = text("x")
            .modifiers(ForegroundStyle(pathland_view::Color::token("color.primary")))
            .build();
        assign_ids(&mut root, &mut 1);
        let mut engine = Engine::new();
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            engine.emit(&root, &mut guest).unwrap();
            guest.end_frame();
        }
        let mut host = Host::new(&mut mem, &layout);
        let mut tree = RenderTree::default();
        tree.apply_frame(&host.frames()[0]);
        assert_eq!(
            tree.node(1).unwrap().properties.get(&property_id::COLOR).copied(),
            Some(0xFF_2563EB)
        );

        // META::SET_COLOR_SCHEME(DARK) forces the dark layer.
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            guest
                .set_color_scheme(pathland_core::color_scheme_mode::DARK)
                .unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            tree.apply_frame(&host.frames()[0]);
        }
        assert_eq!(tree.scheme(), Scheme::Dark);
        assert_eq!(
            tree.node(1).unwrap().properties.get(&property_id::COLOR).copied(),
            Some(0xFF_60A5FA)
        );

        // A base override + RESET_THEME returns to the forced-dark default.
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            guest
                .set_design_token("color.primary", value_type::COLOR, 0xFF_112233)
                .unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            tree.apply_frame(&host.frames()[0]);
        }
        assert_eq!(
            tree.node(1).unwrap().properties.get(&property_id::COLOR).copied(),
            Some(0xFF_112233)
        );
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            guest.reset_theme().unwrap();
            guest.end_frame();
            let mut host = Host::new(&mut mem, &layout);
            tree.apply_frame(&host.frames()[0]);
        }
        assert_eq!(
            tree.node(1).unwrap().properties.get(&property_id::COLOR).copied(),
            Some(0xFF_60A5FA),
            "reset theme falls back to the forced-dark default"
        );
    }

    #[test]
    fn generative_space_ref_resolves_against_base() {
        let layout = MemoryLayout::default();
        let mut mem = vec![0u8; layout.total_bytes()];
        init_memory(&mut mem, &layout);
        let mut guest = Guest::new(&mut mem, &layout);
        guest.begin_frame();
        guest.create_node(1, component_type::VSTACK).unwrap();
        let path_ref = guest.alloc_str("space.2").unwrap();
        guest
            .set_property(1, property_id::SPACING, value_type::DESIGN_TOKEN, path_ref)
            .unwrap();
        guest.end_frame();

        let mut host = Host::new(&mut mem, &layout);
        let mut tree = RenderTree::default();
        tree.apply_frame(&host.frames()[0]);
        let bits = tree
            .node(1)
            .unwrap()
            .properties
            .get(&property_id::SPACING)
            .copied()
            .unwrap();
        assert_eq!(f32::from_bits(bits), 8.0, "space.base (4.0) × 2");
    }

    #[test]
    fn renderer_placeholder_compiles() {
        // Ensures the renderer type is constructible without a display.
        let _r = GtkRenderer::new();
    }

    #[test]
    fn widget_kind_maps_grouped_components() {
        use component_type::*;
        assert_eq!(widget_kind(VSTACK), WidgetKind::Stack);
        assert_eq!(widget_kind(HSTACK), WidgetKind::Stack);
        assert_eq!(widget_kind(LAZY_VSTACK), WidgetKind::Stack);
        assert_eq!(widget_kind(LAZY_HSTACK), WidgetKind::Stack);
        assert_eq!(widget_kind(TEXT), WidgetKind::Text);
        assert_eq!(widget_kind(BUTTON), WidgetKind::Button);
        assert_eq!(widget_kind(GRID), WidgetKind::Grid);
        assert_eq!(widget_kind(LAZY_VGRID), WidgetKind::Grid);
        assert_eq!(widget_kind(LAZY_HGRID), WidgetKind::Grid);
        assert_eq!(widget_kind(SCROLLVIEW), WidgetKind::ScrollView);
        assert_eq!(widget_kind(ZSTACK), WidgetKind::Overlay);
        assert_eq!(widget_kind(SPACER), WidgetKind::Spacer);
        assert_eq!(widget_kind(IMAGE), WidgetKind::Image);
        assert_eq!(widget_kind(ICON), WidgetKind::Icon);
        assert_eq!(widget_kind(TOGGLE), WidgetKind::Toggle);
        assert_eq!(widget_kind(SLIDER), WidgetKind::Slider);
        assert_eq!(widget_kind(TEXT_FIELD), WidgetKind::TextField);
        assert_eq!(widget_kind(TEXT_EDITOR), WidgetKind::TextEditor);
        assert_eq!(widget_kind(COLOR), WidgetKind::Color);
        assert_eq!(widget_kind(SHAPE), WidgetKind::Shape);
        assert_eq!(widget_kind(DIVIDER), WidgetKind::Divider);
        assert_eq!(widget_kind(PROGRESS_VIEW), WidgetKind::ProgressView);
        assert_eq!(widget_kind(GAUGE), WidgetKind::Gauge);
        assert_eq!(widget_kind(STEPPER), WidgetKind::Stepper);
        assert_eq!(widget_kind(DATE_PICKER), WidgetKind::DatePicker);
        assert_eq!(widget_kind(PICKER), WidgetKind::Picker);
        assert_eq!(widget_kind(MENU), WidgetKind::Menu);
        assert_eq!(widget_kind(COLOR_PICKER), WidgetKind::ColorPicker);
        assert_eq!(widget_kind(VIDEO), WidgetKind::Media);
        assert_eq!(widget_kind(MEDIA_CONTROLLER), WidgetKind::Invisible);
        // In-flight interaction: an inbound VALUE write is skipped while the
        // user is dragging the control (spec EVENTS.md).
        assert!(should_apply_value(false));
        assert!(!should_apply_value(true));
        // Components without a mapping fall back to a blank widget.
        assert_eq!(widget_kind(COMMENT), WidgetKind::Blank);
    }

    #[test]
    fn media_controller_detection_and_asset_resolution() {
        // Only a MEDIA_CONTROLLER owns a playback (spec/MEDIA.md); a VIDEO
        // surface does not, and neither does an unrelated node.
        let controller = HostNode {
            component_type: component_type::MEDIA_CONTROLLER,
            ..Default::default()
        };
        assert!(is_media_controller(&controller));
        let video = HostNode {
            component_type: component_type::VIDEO,
            ..Default::default()
        };
        assert!(!is_media_controller(&video));
        let vstack = HostNode {
            component_type: component_type::VSTACK,
            ..Default::default()
        };
        assert!(!is_media_controller(&vstack));

        // No asset root → sources pass through unchanged.
        *ASSET_ROOT.lock().unwrap() = None;
        assert_eq!(resolve_asset("/_pathland/assets/audio/track1.mp3"), "/_pathland/assets/audio/track1.mp3");
        assert_eq!(resolve_asset("/local/track.mp3"), "/local/track.mp3");

        // An asset root maps web-style paths to the local copy.
        set_asset_root("/tmp/pathland-assets/_pathland".to_string());
        assert_eq!(resolve_asset("/_pathland/assets/audio/track1.mp3"), "/tmp/pathland-assets/_pathland/assets/audio/track1.mp3");
        assert_eq!(resolve_asset("/local/track.mp3"), "/local/track.mp3");
        *ASSET_ROOT.lock().unwrap() = None;
    }

    #[test]
    fn media_seek_is_echo_guarded() {
        // A user drag is a real seek (> 0.25s from the current position)…
        assert!(should_seek(30.0, 120.0));
        assert!(should_seek(120.0, 30.0));
        // …but the app's MEDIA_TIME_UPDATED echo is near-identical and must not.
        assert!(!should_seek(120.0, 120.1));
        assert!(!should_seek(120.1, 120.0));
        assert!(!should_seek(30.0, 30.0));
    }

    #[test]
    fn media_seek_is_change_gated() {
        // The seek runs only when MEDIA_POSITION CHANGES (delta semantics, the
        // web client's behavior): re-reading the retained value on every
        // reconcile must not re-seek to the stale target as playback advances.
        assert!(seek_target_changed(None, 0.0), "the first read is a change");
        assert!(seek_target_changed(Some(0.0), 30.0), "a real seek changes the target");
        assert!(!seek_target_changed(Some(30.0), 30.0), "the retained target re-read is a no-op");
        assert!(!seek_target_changed(Some(30.0), 30.004), "tiny jitter is not a change");
    }

    #[test]
    fn media_time_reports_advance_at_thirty_per_second() {
        // A MEDIA_TIME_UPDATED is reported when the position advanced at least
        // one cadence step (≈ every 33 ms) since the last report — the cap the
        // web client uses (slider ticks follow the native source, up to 30/s).
        assert!(TIME_REPORT_MAX_INTERVAL_S < 0.05, "≈1/30 s cap");
        assert!(!should_report_time(0.0, 0.02));
        assert!(!should_report_time(10.0, 10.03), "below one cadence step");
        assert!(should_report_time(0.0, TIME_REPORT_MAX_INTERVAL_S));
        assert!(should_report_time(0.0, 0.1), "a real playback step > 33 ms");
        assert!(should_report_time(0.0, 1.0));
        assert!(should_report_time(10.0, 11.2));
        // Backward jumps (a seek the app applied) also report.
        assert!(should_report_time(30.0, 20.0));
    }

    #[test]
    fn container_kinds_are_recognized() {
        use component_type::*;
        for ct in [VSTACK, HSTACK, GRID, SCROLLVIEW, ZSTACK, VIDEO] {
            assert!(is_container(ct), "{ct:#x} should be a container");
        }
        for ct in [TEXT, BUTTON, SPACER, IMAGE, TOGGLE, SLIDER, MEDIA_CONTROLLER] {
            assert!(!is_container(ct), "{ct:#x} should not be a container");
        }
    }

    #[test]
    fn composite_button_bodies_lay_out_horizontally() {
        use component_type::*;
        // A BUTTON composite body is a row (parity with the HTML inline-flex
        // button); TOGGLE/MENU bodies stay vertical (HTML block/inline-block).
        assert!(composite_horizontal(BUTTON));
        assert!(!composite_horizontal(TOGGLE));
        assert!(!composite_horizontal(MENU));
        assert!(!composite_horizontal(HSTACK));
    }

    #[test]
    fn nav_slot_detection_is_route_driven() {
        use component_type::*;
        // A stack carrying ROUTE is a navigation slot.
        let mut node = test_node(1, VSTACK, vec![2], HashMap::new(), HashMap::new());
        assert!(!is_nav_slot(&node), "no ROUTE → not a nav slot");
        node.strings.insert(property_id::ROUTE, "/users/42".into());
        assert!(is_nav_slot(&node), "VSTACK + ROUTE → nav slot");
        node.component_type = HSTACK;
        assert!(is_nav_slot(&node), "HSTACK + ROUTE → nav slot");
        node.component_type = TEXT;
        assert!(!is_nav_slot(&node), "ROUTE on a leaf is not a nav slot");
    }

    #[test]
    fn nav_chrome_mode_is_f32_enum() {
        use component_type::*;
        let mut node = test_node(1, VSTACK, vec![], HashMap::new(), HashMap::new());
        assert!(!is_custom_chrome(&node), "missing NAV_CHROME → PlatformDefault");
        // Custom = enum code 1 carried as an F32 bit pattern (spec convention).
        node.properties.insert(property_id::NAV_CHROME, 1.0f32.to_bits());
        assert!(is_custom_chrome(&node), "NAV_CHROME=1.0 → Custom");
        node.properties.insert(property_id::NAV_CHROME, 0.0f32.to_bits());
        assert!(!is_custom_chrome(&node), "NAV_CHROME=0.0 → PlatformDefault");
    }

    #[test]
    fn nav_action_decides_by_depth() {
        // The depth reconcile contract (spec DSL.md §4.5): same route → refresh
        // in place; deeper than the stack → push; same depth + new route →
        // replace the top page.
        assert_eq!(nav_action(3, 3, Some("/b"), "/b"), NavAction::Refresh,
            "visible page already shows the route → refresh in place");
        assert_eq!(nav_action(2, 3, Some("/b"), "/c"), NavAction::Push,
            "deeper than the stack → push a new page");
        assert_eq!(nav_action(3, 3, Some("/b"), "/c"), NavAction::Replace,
            "same depth, different route → replace the top page (a guard redirect)");
        assert_eq!(nav_action(2, 2, Some("/a"), "/c"), NavAction::Replace,
            "a stack reset that kept the top page → replace it");
        // The pop-down step is separate: a shallower depth pops first.
        assert_eq!(nav_action(1, 1, Some("/a"), "/a"), NavAction::Refresh,
            "after popping down to depth 1, a matching root refreshes");
    }

    #[test]
    fn stack_layout_maps_from_opcode_frames() {
        // Hand-crafted opcode frames (not the DSL) drive the renderer's
        // RenderTree + pure layout mapping, exercising spacing/alignment/
        // padding - including a delta frame - without touching GTK widgets.
        use pathland_core::{Host, APPEND, component_type, property_id, value_type};

        let layout = MemoryLayout::default();
        let mut mem = vec![0u8; layout.total_bytes()];
        init_memory(&mut mem, &layout);

        // Frame 1: VSTACK (id 1) with SPACING=4, ALIGNMENT=Center, PADDING=8
        // with a PADDING_TOP override of 2; child TEXT (id 2).
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            guest.create_node(1, component_type::VSTACK).unwrap();
            guest
                .set_property(1, property_id::SPACING, value_type::F32, 4.0f32.to_bits())
                .unwrap();
            guest
                .set_property(1, property_id::ALIGNMENT, value_type::F32, 1.0f32.to_bits())
                .unwrap();
            guest
                .set_property(1, property_id::PADDING, value_type::F32, 8.0f32.to_bits())
                .unwrap();
            guest
                .set_property(1, property_id::PADDING_TOP, value_type::F32, 2.0f32.to_bits())
                .unwrap();
            guest.create_node(2, component_type::TEXT).unwrap();
            guest.insert_child(1, 2, APPEND).unwrap();
            guest.set_text(2, "hi").unwrap();
            guest.end_frame();
        }

        let mut tree = RenderTree::default();
        {
            let mut host = Host::new(&mut mem, &layout);
            tree.apply_frame(&host.frames()[0]);
        }

        let root = tree.root().unwrap().clone();
        let l = crate::layout::stack_layout(&root).unwrap();
        assert_eq!(l.orientation, gtk::Orientation::Vertical);
        assert_eq!(l.spacing, 4);
        assert_eq!(l.child_align, Align::Center);
        assert_eq!(
            crate::layout::padding_from(&root),
            crate::layout::Edges { top: 2, right: 8, bottom: 8, left: 8 }
        );

        // Frame 2 (delta): SPACING 4->12, ALIGNMENT Center->End.
        {
            let mut guest = Guest::new(&mut mem, &layout);
            guest.begin_frame();
            guest
                .set_property(1, property_id::SPACING, value_type::F32, 12.0f32.to_bits())
                .unwrap();
            guest
                .set_property(1, property_id::ALIGNMENT, value_type::F32, 2.0f32.to_bits())
                .unwrap();
            guest.end_frame();
        }
        {
            let mut host = Host::new(&mut mem, &layout);
            tree.apply_frame(&host.frames()[0]);
        }

        let root = tree.root().unwrap().clone();
        let l = crate::layout::stack_layout(&root).unwrap();
        assert_eq!(l.spacing, 12);
        assert_eq!(l.child_align, Align::End);
    }

    #[test]
    fn text_style_scale_maps_known_codes() {
        assert_eq!(text_style_scale(0), Some((34.0, 700.0)));
        assert_eq!(text_style_scale(6), Some((15.0, 400.0)));
        assert_eq!(text_style_scale(11), None);
    }

    #[test]
    fn font_design_family_maps_known_codes() {
        assert_eq!(font_design_family(0), None);
        assert_eq!(font_design_family(1), Some("serif"));
        assert_eq!(font_design_family(3), Some("monospace"));
    }

    #[test]
    fn gtk_icon_map_covers_the_whole_canonical_vocabulary() {
        for name in pathland_core::icon::NAMES {
            let mapped = gtk_icon_name(name);
            assert!(mapped.is_some(), "{} has no GTK glyph", name);
            assert!(!mapped.unwrap().is_empty());
        }
        assert_eq!(gtk_icon_name("definitely-not-an-icon"), None);
        assert_eq!(gtk_icon_fallback(), "image-missing");
    }

    #[test]
    fn pango_weight_picks_nearest() {
        assert_eq!(pango_weight(400.0), pango::Weight::Normal);
        assert_eq!(pango_weight(600.0), pango::Weight::Semibold);
        assert_eq!(pango_weight(700.0), pango::Weight::Bold);
    }

    #[test]
    fn view_that_fits_maps_to_the_fit_slot() {
        assert_eq!(
            widget_kind(component_type::VIEW_THAT_FITS),
            WidgetKind::Fit
        );
        assert!(is_container(component_type::VIEW_THAT_FITS));
    }

    #[test]
    fn gdk_key_codes_map_to_the_canonical_set() {
        use pathland_core::key;
        assert_eq!(
            gdk_key_code(gtk::gdk::ffi::GDK_KEY_Up as u32),
            Some(key::ARROW_UP)
        );
        assert_eq!(
            gdk_key_code(gtk::gdk::ffi::GDK_KEY_Return as u32),
            Some(key::ENTER)
        );
        assert_eq!(
            gdk_key_code(gtk::gdk::ffi::GDK_KEY_Tab as u32),
            Some(key::TAB)
        );
        assert_eq!(gdk_key_code(b'a' as u32), Some(0x41));
        assert_eq!(gdk_key_code(b'7' as u32), Some(0x37));
        assert_eq!(gdk_key_code(gtk::gdk::ffi::GDK_KEY_F1 as u32), None);
    }

    #[test]
    fn gdk_modifiers_map_to_the_canonical_mask() {
        use gtk::gdk::ModifierType;
        assert_eq!(gdk_modifiers(ModifierType::empty()), 0);
        let all = ModifierType::SHIFT_MASK
            | ModifierType::CONTROL_MASK
            | ModifierType::ALT_MASK
            | ModifierType::SUPER_MASK;
        assert_eq!(gdk_modifiers(all), 0x0F);
    }

    #[test]
    fn lazy_scroll_target_alignments() {
        // item [100, 140) in a 200px viewport starting at 0.
        assert_eq!(lazy_scroll_target(100.0, 40.0, 0.0, 200.0, 0), None);
        assert_eq!(lazy_scroll_target(300.0, 40.0, 0.0, 200.0, 0), Some(140.0));
        assert_eq!(lazy_scroll_target(300.0, 40.0, 400.0, 200.0, 0), Some(300.0));
        assert_eq!(lazy_scroll_target(300.0, 40.0, 0.0, 200.0, 1), Some(300.0));
        assert_eq!(lazy_scroll_target(300.0, 40.0, 0.0, 200.0, 2), Some(220.0));
        assert_eq!(lazy_scroll_target(300.0, 40.0, 0.0, 200.0, 3), Some(140.0));
    }

    /// A minimal `HostNode` for headless widget/kind tests.
    fn test_node(
        id: u32,
        component_type: u16,
        children: Vec<u32>,
        properties: HashMap<u16, u32>,
        strings: HashMap<u16, String>,
    ) -> HostNode {
        HostNode {
            id,
            component_type,
            text: None,
            attributed: None,
            parent: None,
            children,
            properties,
            strings,
            token_refs: Default::default(),
            lists: HashMap::new(),
            date: None,
        }
    }
}
