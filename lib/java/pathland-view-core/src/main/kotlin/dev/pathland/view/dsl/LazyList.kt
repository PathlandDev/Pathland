package dev.pathland.view.dsl

import dev.pathland.core.protocol.Commands
import dev.pathland.core.protocol.Components
import dev.pathland.core.protocol.Properties
import dev.pathland.view.core.Environment
import dev.pathland.view.core.Platform
import dev.pathland.view.core.Roles
import dev.pathland.view.core.View
import dev.pathland.view.core.Viewport
import dev.pathland.view.core.signal.Signal
import dev.pathland.view.core.signal.Signals
import dev.pathland.view.core.signal.WritableSignal
import dev.pathland.view.data.PagedDataSource
import dev.pathland.view.engine.Emitter
import dev.pathland.view.engine.KeyInput
import dev.pathland.view.engine.PathlandNode
import dev.pathland.view.engine.VisibleRangeInput
import java.util.function.Consumer
import kotlin.math.abs
import kotlin.math.ceil

private const val MIN_BASE_OVERSCAN = 6
private const val MAX_PREFETCH_FLOOR = 64
private const val MAX_PREFETCH_VIEWPORTS = 3
private const val BASE_VIEWPORT_FRACTION = 0.5
private const val LEARNED_STEP_FRACTION = 0.5
private const val LATENCY_BUDGET_MS = 150.0
private const val DEFAULT_WINDOW = 20

/** The base margin kept on both sides of the viewport, in rows. */
private fun baseMargin(visibleCount: Int): Int =
    maxOf(MIN_BASE_OVERSCAN, ceil(visibleCount * BASE_VIEWPORT_FRACTION).toInt())

/** The largest margin (per side) the engine will emit for one report. */
private fun marginCap(visibleCount: Int): Int =
    maxOf(MAX_PREFETCH_VIEWPORTS * visibleCount, MAX_PREFETCH_FLOOR)

/** How far the learned margin may grow from one undershooting report. */
private fun learnedStep(visibleCount: Int): Int =
    maxOf(1, ceil(visibleCount * LEARNED_STEP_FRACTION).toInt())

/**
 * Derives the lazy window from the renderer's visible-range reports. The engine
 * keeps a base margin plus a bounded, directional prefetch from the observed
 * report velocity, and learns from reports that outrun the previously emitted
 * window so rows arrive before they enter the viewport
 * (spec/LAYOUT.md §Virtual extent, ADR-0015).
 */
private class LazyWindowTracker {
    private var lastVisible: IntRange? = null
    private var lastVisibleAt = 0L
    private var lastEmitted: IntRange? = null
    private var learnedMargin = 0

    /** Record the window the engine actually emitted this frame. */
    fun noteEmitted(range: IntRange) {
        if (!range.isEmpty()) lastEmitted = range
    }

    fun window(firstVisible: Int, visibleCount: Int, total: Int): IntRange {
        if (total <= 0 || visibleCount <= 0) {
            lastVisible = null
            lastEmitted = null
            learnedMargin = 0
            return IntRange.EMPTY
        }
        val now = System.nanoTime()
        val previous = lastVisible
        val delta = if (previous == null) 0 else firstVisible - previous.first
        val elapsedMs = if (previous == null) {
            0.0
        } else {
            ((now - lastVisibleAt) / 1_000_000.0).coerceAtLeast(0.1)
        }
        lastVisible = firstVisible until (firstVisible + visibleCount)
        lastVisibleAt = now

        // Feedback: if the report outran the window we emitted last time, grow
        // the learned margin; otherwise relax it so idle lists stay compact.
        val cap = marginCap(visibleCount)
        lastEmitted?.let { emitted ->
            val undershoot = maxOf(
                0,
                emitted.first - firstVisible,
                (firstVisible + visibleCount - 1) - emitted.last,
            )
            learnedMargin = if (undershoot > 0) {
                minOf(cap, learnedMargin + minOf(undershoot, learnedStep(visibleCount)))
            } else {
                maxOf(0, learnedMargin - 1)
            }
        }
        val margin = minOf(baseMargin(visibleCount) + learnedMargin, cap)
        val velocity = if (previous == null || delta == 0) 0.0 else abs(delta) / elapsedMs
        val velocityExtra = if (previous == null || delta == 0) {
            0
        } else {
            ceil(velocity * LATENCY_BUDGET_MS).toInt()
        }
        // Cover the next report interval (the last delta) as well as the
        // estimated transport latency, bounded by the per-report cap.
        val travelExtra = if (previous == null || delta == 0) {
            0
        } else {
            minOf(abs(delta) + velocityExtra, cap)
        }
        val start = (firstVisible - margin - if (delta < 0) travelExtra else 0)
            .coerceAtLeast(0)
        val end = (firstVisible + visibleCount - 1 + margin +
            if (delta > 0) travelExtra else 0).coerceAtMost(total - 1)
        return if (end >= start) start..end else IntRange.EMPTY
    }
}

/**
 * A `ForEach` used as a lazy-stack data source. Outside a lazy stack it renders
 * eagerly; in a regular stack its rows are expanded as direct children. Inside
 * a lazy stack the engine materializes only the visible window
 * (spec/DSL.md §Virtualized lists).
 */
internal open class ForEachView<T>(
    private val itemsSignal: Signal<List<T>>,
    private val keyOf: ((T) -> Any)?,
    internal val itemExtent: Float?,
    internal val itemExtents: List<Float>?,
    private val content: PathlandScope.(T, Int) -> Unit,
) : View {

    /** Render eager rows directly into a stack parent rather than adding a wrapper stack. */
    internal fun renderRows(env: Environment): List<PathlandNode> {
        val list = itemsSignal.get()
        return list.mapIndexed { index, item ->
            rowView { content(item, index) }.render(rowEnvironment(env, index))
        }
    }

    open fun count(): Int = itemsSignal.get().size

    open fun row(index: Int): View {
        val list = itemsSignal.get()
        return rowView { content(list[index], index) }
    }

    open fun key(index: Int): Any {
        val list = itemsSignal.get()
        return keyOf?.invoke(list[index]) ?: index
    }

    /** Ask the data source to load the absolute item range `[first, last]`. */
    open fun prefetch(first: Int, last: Int) = Unit

    /**
     * The environment a row renders in: its own persisted-state scope, keyed by
     * the `ForEach` item key (or absolute index), so row-local `state(...)` is
     * independent per row and survives window eviction.
     */
    fun rowEnvironment(env: Environment, index: Int): Environment {
        val session = env.state() ?: return env
        return Environment(session.scopedTo("row:" + key(index)))
    }

    override fun renderNode(env: Environment): PathlandNode {
        val node = PathlandNode(Components.VSTACK)
        node.children.addAll(renderRows(env))
        return node
    }
}

/**
 * A `ForEach` over a [PagedDataSource]. Only the loaded rows render; unloaded
 * rows render the app's placeholder (or a spacer) at the same extent. The lazy
 * stack calls [prefetch] for the initial and visible windows.
 */
internal class PagedForEachView<T>(
    private val source: PagedDataSource<T>,
    private val keyOf: ((T) -> Any)?,
    itemExtent: Float,
    private val placeholder: (PathlandScope.(Int) -> Unit)?,
    private val content: PathlandScope.(T, Int) -> Unit,
) : ForEachView<T>(
    Signals.constant(emptyList()),
    keyOf,
    itemExtent,
    null,
    { _, _ -> },
) {

    override fun count(): Int = source.total.get()

    override fun row(index: Int): View {
        // Subscribe to page arrivals so the lazy slot re-renders when a page loads.
        source.version.get()
        val item = source.row(index)
        return if (item == null) {
            rowView {
                if (placeholder != null) {
                    placeholder.invoke(this, index)
                } else {
                    Spacer()
                }
            }
        } else {
            rowView { content(item, index) }
        }
    }

    override fun key(index: Int): Any {
        val item = source.row(index)
        return if (item != null) keyOf?.invoke(item) ?: index else index
    }

    override fun prefetch(first: Int, last: Int) {
        source.ensureLoaded(first, last)
    }

    override fun renderNode(env: Environment): PathlandNode =
        throw IllegalStateException(
            "a PagedDataSource ForEach must be used inside a LazyVStack/LazyHStack/" +
                "LazyVGrid/LazyHGrid",
        )
}

/**
 * A windowed `LAZY_VSTACK`/`LAZY_HSTACK`. The app supplies the data source; the
 * engine owns the visible window and reports/consumes `VISIBLE_RANGE`
 * (spec/LAYOUT.md §Virtual extent).
 */
internal class LazyStackView(
    private val component: Int,
    private val vertical: Boolean,
    private val data: ForEachView<*>,
    private val alignment: Signal<*>?,
    private val spacingSignal: Signal<Float>?,
    private val spacingValue: Float?,
    private val pin: Signal<Int?>? = null,
    private val visibleRangeListener: ((Int, Int) -> Unit)? = null,
    private val selection: LazySelection? = null,
) : View {
    init {
        require(selection == null || pin == null) {
            "pin and selection are mutually exclusive; do not pass both"
        }
    }

    private var window: WritableSignal<IntRange>? = null
    private val tracker = LazyWindowTracker()
    /** A range reported before ITEM_COUNT was known; applied when the count arrives. */
    private var pendingVisible: Pair<Int, Int>? = null
    /** A keyboard reveal target not yet reported visible by the renderer. */
    private var pendingReveal: Int? = null
    /** The item index to re-emit as `SCROLL_TO_ITEM` until the target is visible. */
    private var revealCommand: Int? = null
    /** The jumped window for the pending reveal, applied until the renderer reports it. */
    private var revealWindow: IntRange? = null

    override fun renderNode(env: Environment): PathlandNode {
        val node = PathlandNode(component)
        when {
            spacingSignal != null -> node.property(Properties.SPACING, spacingSignal)
            spacingValue != null -> node.properties[Properties.SPACING] = spacingValue
        }
        alignment?.let { node.property(Properties.ALIGNMENT, it) }

        val count = data.count()
        val extents = data.itemExtents
        check(extents == null || extents.size == count) {
            "ForEach itemExtents size ${extents?.size} does not match the item count $count"
        }
        val spacing = spacingValue
            ?: spacingSignal?.let { Signals.untracked { it.get() } }
            ?: 0f

        val emitter = Emitter.current()
        val inheritedWindow = emitter?.currentSlotOldLazyWindow()
        val windowSignal = window ?: inheritedWindow ?: Signals.signal(IntRange.EMPTY)
        window = windowSignal

        val extent = when {
            extents != null && extents.isNotEmpty() -> extents.sum() / extents.size
            count == 0 -> data.itemExtent ?: emitter?.currentSlotOldLazyExtent() ?: 0f
            data.itemExtent != null -> data.itemExtent
            emitter?.currentSlotOldLazyExtent() != null -> emitter.currentSlotOldLazyExtent()!!
            else -> inferExtent(data, env, vertical)
        }

        var first = 0
        var end = -1
        if (count > 0) {
            val pending = pendingVisible
            val initial = if (pending != null) {
                Signals.untracked {
                    windowSignal.set(tracker.window(pending.first, pending.second, count))
                    pendingVisible = null
                    true
                }
                windowSignal.get()
            } else if (windowSignal.get().isEmpty()) {
                Signals.untracked {
                    windowSignal.set(initialWindow(count, extent, vertical))
                    true
                }
                windowSignal.get()
            } else {
                windowSignal.get()
            }
            first = initial.first.coerceIn(0, count - 1)
            end = initial.last.coerceIn(first, count - 1)
            if (first != initial.first || end != initial.last) {
                Signals.untracked { windowSignal.set(first..end); true }
            }
        }
        revealWindow?.let { window ->
            if (count > 0 && window.first <= count - 1) {
                first = window.first.coerceIn(0, count - 1)
                end = window.last.coerceIn(first, count - 1)
            }
        }
        // @ref spec/EVENTS.md#focus-reveal [implements] — keyboard reveal
        // A keyboard selection outside the emitted window jumps the window to
        // the target instead of unioning the gap; the renderer scrolls the
        // container to the item and then focuses the materialized row. The jump
        // is applied to this render only: writing the window signal during a
        // render re-enters the effect and can reconcile a partially assigned
        // component tree. The visible-range report that follows the scroll sets
        // the window signal on the input path instead.
        if (count > 0 && selection != null) {
            val selected = selection.selectedIndex.get()
            if (pendingReveal != null && pendingReveal != selected) {
                pendingReveal = null
                revealCommand = null
                revealWindow = null
            }
            selection.consumeReveal()?.let { pendingReveal = it.coerceIn(0, count - 1) }
            val target = pendingReveal
            if (target != null) {
                if (target < first || target > end) {
                    val span = (end - first + 1).coerceAtLeast(1)
                    first = (target - span / 2).coerceIn(0, (count - span).coerceAtLeast(0))
                    end = (first + span - 1).coerceAtMost(count - 1)
                    revealWindow = first..end
                }
                // One-shot reveal: the renderer scrolls the item to the nearest
                // edge; focus follows. Near targets need this too (GTK does not
                // auto-reveal on grab_focus).
                revealCommand = target
            }
        }
        // @ref spec/LAYOUT.md#virtual-extent-lazy-containers [implements] — focused-row pin
        // Union the selected/pinned item into the emitted window without changing
        // the visible-range window.
        val geometry = LazySelectionGeometry(LazySelectionKind.STACK, vertical, 1)
        // Selection never auto-pins: the selected row is materialized only while
        // the window covers it, so scrolling cannot emit an O(gap) prefix. An
        // explicit app pin is honored only within one window span of the window.
        val pinned = pin?.get()
        if (count > 0 && pinned != null && end >= first) {
            val index = pinned.coerceIn(0, count - 1)
            val span = (end - first + 1).coerceAtLeast(1)
            val min = (first - span).coerceAtLeast(0)
            val max = (end + span).coerceAtMost(count - 1)
            if (index in min..max) {
                if (index < first) first = index
                if (index > end) end = index
            }
        }
        if (count > 0 && end >= first) tracker.noteEmitted(first..end)
        revealCommand?.let { node.scrollToItem = it; revealCommand = null }

        val firstOffset = if (extents != null) {
            var sum = 0f
            for (index in 0 until first) sum += extents[index]
            sum + spacing * first
        } else {
            first * (extent + spacing)
        }
        val totalExtent = if (count == 0) {
            0f
        } else if (extents != null) {
            var sum = 0f
            for (value in extents) sum += value
            sum + spacing * (count - 1)
        } else {
            count * extent + (count - 1) * spacing
        }

        // Property insertion order follows the protocol id order so the
        // cross-language engine traces match the canonical Rust emitter.
        node.properties[Properties.ITEM_COUNT] = count
        node.properties[Properties.ITEM_EXTENT] = extent
        node.properties[Properties.FIRST_ITEM_INDEX] = first
        if (extents != null && count > 0) {
            node.properties[Properties.ITEM_EXTENTS] =
                FloatArray(end - first + 1) { extents[first + it] }
            node.properties[Properties.FIRST_ITEM_OFFSET] = firstOffset
            node.properties[Properties.TOTAL_EXTENT] = totalExtent
        }
        node.properties[Properties.EVENT_LISTENERS] =
            (node.properties[Properties.EVENT_LISTENERS] as? Int ?: 0) or
                Commands.Listeners.VISIBLE_RANGE
        selection?.let { applySelectionContainer(node, it, geometry, count) }
        node.lazyWindow = windowSignal
        node.lazyExtent = extent
        if (count > 0 && end >= first) {
            data.prefetch(first, end)
        }
        node.visibleRangeInput = VisibleRangeInput { firstVisible, visibleCount ->
            if (data.count() <= 0) {
                // Keep the requested range until the source reports ITEM_COUNT;
                // otherwise the list would reset to the initial top window.
                if (visibleCount > 0) {
                    pendingVisible = firstVisible to visibleCount
                }
                return@VisibleRangeInput
            }
            pendingVisible = null
            val count = data.count()
            val window = tracker.window(firstVisible, visibleCount, count)
            windowSignal.set(window)
            if (!window.isEmpty()) {
                data.prefetch(window.first, window.last)
            }
            pendingReveal?.let { target ->
                if (target in firstVisible until (firstVisible + visibleCount)) {
                    pendingReveal = null
                    revealCommand = null
                    revealWindow = null
                }
            }
            visibleRangeListener?.invoke(firstVisible, visibleCount)
        }

        if (count == 0) {
            // Let a paged source load the first page/count even before the
            // window is known.
            data.prefetch(0, DEFAULT_WINDOW - 1)
            node.lazyKeys = emptyList()
            node.lazyNodes = LinkedHashMap()
            return node
        }

        val mainProperty = if (vertical) Properties.HEIGHT else Properties.WIDTH
        val keys = ArrayList<Any>(end - first + 1)
        val nodes = LinkedHashMap<Any, PathlandNode>()
        for (index in first..end) {
            val key = data.key(index)
            keys.add(key)
            val rowView = data.row(index)
            val decorated = selection?.decorate(index, rowView, geometry, count) ?: rowView
            val child = decorated.render(data.rowEnvironment(env, index))
            val rowExtent = extents?.get(index) ?: extent
            child.properties[mainProperty] = rowExtent
            child.propertyBindings.remove(mainProperty)
            node.children.add(child)
            nodes[key] = child
        }
        node.lazyKeys = keys
        node.lazyNodes = nodes
        return node
    }

    private fun inferExtent(data: ForEachView<*>, env: Environment, vertical: Boolean): Float {
        val probe = Signals.untracked { data.row(0).renderNode(env) }
        val property = if (vertical) Properties.HEIGHT else Properties.WIDTH
        val value = probe.properties[property]
        if (value is Float && value.isFinite() && value > 0f) return value
        val axis = if (vertical) "height" else "width"
        throw IllegalStateException(
            "A virtualized Lazy${if (vertical) "V" else "H"}Stack requires each ForEach row " +
                "to declare a fixed $axis frame (e.g. .frame($axis = 44f)) " +
                "or ForEach(itemExtent = … / itemExtents = …) (spec/DSL.md §Virtualized lists)",
        )
    }

    private fun initialWindow(count: Int, extent: Float, vertical: Boolean): IntRange {
        val viewport: Viewport? = Environment.value(Platform.VIEWPORT).get()
        val size = if (vertical) viewport?.height ?: 0f else viewport?.width ?: 0f
        val visible = if (size > 0f && extent > 0f) {
            ceil(size / extent).toInt()
        } else {
            DEFAULT_WINDOW
        }
        val items = (visible + baseMargin(visible)).coerceIn(1, count)
        return 0 until items
    }
}

/**
 * A windowed `LAZY_VGRID`/`LAZY_HGRID`. The window unit is a **row** (VGrid) or
 * **column** (HGrid); `ITEM_COUNT` is the unit count, `ITEM_EXTENT` the row
 * height / column width, and `FIRST_ITEM_INDEX` the first visible unit. The
 * emitted children are the cells of those units (row-major for VGrid,
 * column-major for HGrid).
 */
internal class LazyGridWindowView(
    private val component: Int,
    private val vertical: Boolean,
    private val data: ForEachView<*>,
    private val tracks: Int,
    private val alignment: Signal<*>?,
    private val spacingSignal: Signal<Float>?,
    private val spacingValue: Float?,
    private val gridTracks: String?,
    private val pin: Signal<Int?>? = null,
    private val visibleRangeListener: ((Int, Int) -> Unit)? = null,
    private val selection: LazySelection? = null,
) : View {
    init {
        require(selection == null || pin == null) {
            "pin and selection are mutually exclusive; do not pass both"
        }
    }

    private var window: WritableSignal<IntRange>? = null
    private val tracker = LazyWindowTracker()
    /** A range reported before ITEM_COUNT was known; applied when the count arrives. */
    private var pendingVisible: Pair<Int, Int>? = null
    /** A keyboard reveal target not yet reported visible by the renderer. */
    private var pendingReveal: Int? = null
    /** The item index to re-emit as `SCROLL_TO_ITEM` until the target is visible. */
    private var revealCommand: Int? = null
    /** The jumped window for the pending reveal, applied until the renderer reports it. */
    private var revealWindow: IntRange? = null

    override fun renderNode(env: Environment): PathlandNode {
        val node = PathlandNode(component)
        when {
            spacingSignal != null -> node.property(Properties.SPACING, spacingSignal)
            spacingValue != null -> node.properties[Properties.SPACING] = spacingValue
        }
        alignment?.let { node.property(Properties.ALIGNMENT, it) }
        if (vertical) {
            node.properties[Properties.GRID_COLUMNS] = tracks.toFloat()
        } else {
            node.properties[Properties.GRID_ROWS] = tracks.toFloat()
        }
        gridTracks?.let { node.properties[Properties.GRID_TRACKS] = it }

        check(data.itemExtents == null) {
            "variable item extents are not supported for lazy grids yet; use a uniform itemExtent"
        }
        val itemCount = data.count()
        val unitCount = if (itemCount == 0) 0 else (itemCount + tracks - 1) / tracks
        val emitter = Emitter.current()
        val inheritedWindow = emitter?.currentSlotOldLazyWindow()
        val windowSignal = window ?: inheritedWindow ?: Signals.signal(IntRange.EMPTY)
        window = windowSignal

        val extent = when {
            unitCount == 0 -> data.itemExtent ?: emitter?.currentSlotOldLazyExtent() ?: 0f
            data.itemExtent != null -> data.itemExtent
            emitter?.currentSlotOldLazyExtent() != null -> emitter.currentSlotOldLazyExtent()!!
            else -> inferExtent(data, env, vertical)
        }

        var first = 0
        var end = -1
        if (unitCount > 0) {
            val pending = pendingVisible
            val initial = if (pending != null) {
                Signals.untracked {
                    windowSignal.set(tracker.window(pending.first, pending.second, unitCount))
                    pendingVisible = null
                    true
                }
                windowSignal.get()
            } else if (windowSignal.get().isEmpty()) {
                Signals.untracked {
                    windowSignal.set(initialWindow(unitCount, extent, vertical))
                    true
                }
                windowSignal.get()
            } else {
                windowSignal.get()
            }
            first = initial.first.coerceIn(0, unitCount - 1)
            end = initial.last.coerceIn(first, unitCount - 1)
            if (first != initial.first || end != initial.last) {
                Signals.untracked { windowSignal.set(first..end); true }
            }
        }
        revealWindow?.let { window ->
            if (unitCount > 0 && window.first <= unitCount - 1) {
                first = window.first.coerceIn(0, unitCount - 1)
                end = window.last.coerceIn(first, unitCount - 1)
            }
        }

        // @ref spec/EVENTS.md#focus-reveal [implements] — keyboard reveal
        if (unitCount > 0 && selection != null) {
            val selected = selection.selectedIndex.get()
            if (pendingReveal != null && pendingReveal != selected) {
                pendingReveal = null
                revealCommand = null
                revealWindow = null
            }
            selection.consumeReveal()?.let { pendingReveal = it.coerceIn(0, itemCount - 1) }
            val target = pendingReveal
            if (target != null) {
                val unit = target / tracks
                if (unit < first || unit > end) {
                    val span = (end - first + 1).coerceAtLeast(1)
                    first = (unit - span / 2).coerceIn(0, (unitCount - span).coerceAtLeast(0))
                    end = (first + span - 1).coerceAtMost(unitCount - 1)
                    revealWindow = first..end
                }
                revealCommand = target
            }
        }

        val geometry = LazySelectionGeometry(LazySelectionKind.GRID, vertical, tracks)
        // As for stacks: selection does not auto-pin; an explicit app pin is
        // bounded to one window span.
        val pinnedUnit = pin?.get()?.let { index ->
            if (itemCount <= 0) null else index.coerceIn(0, itemCount - 1) / tracks
        }
        if (unitCount > 0 && pinnedUnit != null && end >= first) {
            val unit = pinnedUnit.coerceIn(0, unitCount - 1)
            val span = (end - first + 1).coerceAtLeast(1)
            val min = (first - span).coerceAtLeast(0)
            val max = (end + span).coerceAtMost(unitCount - 1)
            if (unit in min..max) {
                if (unit < first) first = unit
                if (unit > end) end = unit
            }
        }
        if (unitCount > 0 && end >= first) tracker.noteEmitted(first..end)
        revealCommand?.let { node.scrollToItem = it; revealCommand = null }

        node.properties[Properties.ITEM_COUNT] = unitCount
        node.properties[Properties.ITEM_EXTENT] = extent
        node.properties[Properties.FIRST_ITEM_INDEX] = first
        node.properties[Properties.EVENT_LISTENERS] =
            (node.properties[Properties.EVENT_LISTENERS] as? Int ?: 0) or
                Commands.Listeners.VISIBLE_RANGE
        selection?.let { applySelectionContainer(node, it, geometry, itemCount) }
        node.lazyWindow = windowSignal
        node.lazyExtent = extent
        if (unitCount > 0 && end >= first) {
            data.prefetch(first * tracks, minOf(itemCount, (end + 1) * tracks) - 1)
        }
        node.visibleRangeInput = VisibleRangeInput { firstVisible, visibleCount ->
            if (data.count() <= 0) {
                if (visibleCount > 0) {
                    pendingVisible = firstVisible to visibleCount
                }
                return@VisibleRangeInput
            }
            pendingVisible = null
            val window = tracker.window(firstVisible, visibleCount, unitCount)
            windowSignal.set(window)
            if (!window.isEmpty()) {
                data.prefetch(
                    window.first * tracks,
                    minOf(itemCount, (window.last + 1) * tracks) - 1,
                )
            }
            pendingReveal?.let { target ->
                val firstItem = firstVisible * tracks
                val lastItem = (firstVisible + visibleCount) * tracks
                if (target in firstItem until lastItem) {
                    pendingReveal = null
                    revealCommand = null
                    revealWindow = null
                }
            }
            visibleRangeListener?.invoke(firstVisible, visibleCount)
        }

        if (unitCount == 0) {
            data.prefetch(0, DEFAULT_WINDOW * tracks - 1)
            node.lazyKeys = emptyList()
            node.lazyNodes = LinkedHashMap()
            return node
        }

        val keys = ArrayList<Any>()
        val nodes = LinkedHashMap<Any, PathlandNode>()
        for (unit in first..end) {
            val start = unit * tracks
            for (offset in 0 until tracks) {
                val index = start + offset
                if (index >= itemCount) break
                val key = data.key(index)
                keys.add(key)
                val rowView = data.row(index)
                val decorated = selection?.decorate(index, rowView, geometry, itemCount) ?: rowView
                val child = decorated.render(data.rowEnvironment(env, index))
                node.children.add(child)
                nodes[key] = child
            }
        }
        node.lazyKeys = keys
        node.lazyNodes = nodes
        return node
    }

    private fun inferExtent(data: ForEachView<*>, env: Environment, vertical: Boolean): Float {
        val probe = Signals.untracked { data.row(0).renderNode(env) }
        val property = if (vertical) Properties.HEIGHT else Properties.WIDTH
        val value = probe.properties[property]
        if (value is Float && value.isFinite() && value > 0f) return value
        val axis = if (vertical) "height" else "width"
        throw IllegalStateException(
            "A virtualized Lazy${if (vertical) "V" else "H"}Grid requires each ForEach cell " +
                "to declare a fixed $axis frame (e.g. .frame($axis = 44f)) " +
                "or ForEach(itemExtent = …) (spec/DSL.md §Virtualized lists)",
        )
    }

    private fun initialWindow(count: Int, extent: Float, vertical: Boolean): IntRange {
        val viewport: Viewport? = Environment.value(Platform.VIEWPORT).get()
        val size = if (vertical) viewport?.height ?: 0f else viewport?.width ?: 0f
        val visible = if (size > 0f && extent > 0f) {
            ceil(size / extent).toInt()
        } else {
            DEFAULT_WINDOW
        }
        val units = (visible + baseMargin(visible)).coerceIn(1, count)
        return 0 until units
    }
}

internal fun applySelectionContainer(
    node: PathlandNode,
    selection: LazySelection,
    geometry: LazySelectionGeometry,
    itemCount: Int,
) {
    if (itemCount <= 0) return
    // Read the focus signal here so the container slot re-renders and emits
    // SET_FOCUS when the app changes focus; the container persists across row
    // window slides, so a focused selection cannot be lost/revealed on scroll.
    selection.focusState.get()
    node.properties[Properties.EVENT_LISTENERS] =
        (node.properties[Properties.EVENT_LISTENERS] as? Int ?: 0) or
            Commands.Listeners.FOCUS or Commands.Listeners.KEY_DOWN
    if (geometry.kind == LazySelectionKind.STACK) {
        node.properties[Properties.ROLE] = Roles.LIST.toFloat()
    }
    node.focusBinding = selection.focusState
    node.focusInput = Consumer { selection.onContainerFocusChanged(it) }
    node.keyInput = KeyInput { selection.handleContainerKey(it, geometry, itemCount) }
}

internal fun lazyVStack(
    alignment: Signal<*>?,
    spacingSignal: Signal<Float>?,
    spacingValue: Float?,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit,
): View {
    val children = collectChildren(content)
    val data = children.singleOrNull() as? ForEachView<*>
    require(selection == null || data != null) {
        "LazyVStack with selection requires exactly one ForEach data source"
    }
    return if (data != null) {
        LazyStackView(Components.LAZY_VSTACK, true, data, alignment, spacingSignal, spacingValue, pin, onVisibleRange, selection)
            .registerChild()
    } else {
        coreView(Components.LAZY_VSTACK, children) { node, _ ->
            alignment?.let { node.property(Properties.ALIGNMENT, it) }
            when {
                spacingSignal != null -> node.property(Properties.SPACING, spacingSignal)
                spacingValue != null -> node.properties[Properties.SPACING] = spacingValue
            }
        }.registerChild()
    }
}

internal fun lazyHStack(
    alignment: Signal<*>?,
    spacingSignal: Signal<Float>?,
    spacingValue: Float?,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit,
): View {
    val children = collectChildren(content)
    val data = children.singleOrNull() as? ForEachView<*>
    require(selection == null || data != null) {
        "LazyHStack with selection requires exactly one ForEach data source"
    }
    return if (data != null) {
        LazyStackView(Components.LAZY_HSTACK, false, data, alignment, spacingSignal, spacingValue, pin, onVisibleRange, selection)
            .registerChild()
    } else {
        coreView(Components.LAZY_HSTACK, children) { node, _ ->
            alignment?.let { node.property(Properties.ALIGNMENT, it) }
            when {
                spacingSignal != null -> node.property(Properties.SPACING, spacingSignal)
                spacingValue != null -> node.properties[Properties.SPACING] = spacingValue
            }
        }.registerChild()
    }
}
