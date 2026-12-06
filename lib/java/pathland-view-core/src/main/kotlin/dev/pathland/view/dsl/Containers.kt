package dev.pathland.view.dsl

import dev.pathland.view.core.Alignment
import dev.pathland.view.core.ProxyConfig
import dev.pathland.core.protocol.Components
import dev.pathland.core.protocol.Properties
import dev.pathland.view.core.signal.Signals
import dev.pathland.view.engine.Emitter
import dev.pathland.view.engine.PathlandNode
import dev.pathland.view.core.Environment
import java.util.function.Consumer
import dev.pathland.view.core.HorizontalAlignment
import dev.pathland.view.core.ScrollAxis
import dev.pathland.view.core.VerticalAlignment
import dev.pathland.view.core.View
import dev.pathland.view.core.signal.Signal

private fun childrenOf(content: PathlandScope.() -> Unit): Array<View> = collectChildren(content).toTypedArray()

/* ------------------------------------------------------------------------- */
/* VStack                                                                     */
/* ------------------------------------------------------------------------- */

fun VStack(
    alignment: HorizontalAlignment? = null,
    spacing: Float? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.VSTACK, childrenOf(content).toList()) { node, _ ->
    if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
    if (spacing != null) node.properties[Properties.SPACING] = spacing
}.registerChild()

fun VStack(
    spacing: Int,
    alignment: HorizontalAlignment? = null,
    content: PathlandScope.() -> Unit = {},
): View = VStack(alignment = alignment, spacing = spacing.toFloat(), content = content)

fun VStack(
    spacing: Signal<Float>,
    alignment: HorizontalAlignment? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.VSTACK, childrenOf(content).toList()) { node, _ ->
    if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
    node.property(Properties.SPACING, spacing)
}.registerChild()

fun VStack(
    spacing: dev.pathland.view.core.Length,
    alignment: HorizontalAlignment? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.VSTACK, childrenOf(content).toList()) { node, _ ->
    if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
    node.properties[Properties.SPACING] = spacing
}.registerChild()

fun VStack(
    alignment: Signal<HorizontalAlignment>,
    spacing: Float? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.VSTACK, childrenOf(content).toList()) { node, _ ->
    node.property(Properties.ALIGNMENT, alignment)
    if (spacing != null) node.properties[Properties.SPACING] = spacing
}.registerChild()

/* ------------------------------------------------------------------------- */
/* HStack                                                                     */
/* ------------------------------------------------------------------------- */

fun HStack(
    alignment: VerticalAlignment? = null,
    spacing: Float? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.HSTACK, childrenOf(content).toList()) { node, _ ->
    if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
    if (spacing != null) node.properties[Properties.SPACING] = spacing
}.registerChild()

fun HStack(
    spacing: Int,
    alignment: VerticalAlignment? = null,
    content: PathlandScope.() -> Unit = {},
): View = HStack(alignment = alignment, spacing = spacing.toFloat(), content = content)

fun HStack(
    spacing: Signal<Float>,
    alignment: VerticalAlignment? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.HSTACK, childrenOf(content).toList()) { node, _ ->
    if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
    node.property(Properties.SPACING, spacing)
}.registerChild()

fun HStack(
    spacing: dev.pathland.view.core.Length,
    alignment: VerticalAlignment? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.HSTACK, childrenOf(content).toList()) { node, _ ->
    if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
    node.properties[Properties.SPACING] = spacing
}.registerChild()

fun HStack(
    alignment: Signal<VerticalAlignment>,
    spacing: Float? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.HSTACK, childrenOf(content).toList()) { node, _ ->
    node.property(Properties.ALIGNMENT, alignment)
    if (spacing != null) node.properties[Properties.SPACING] = spacing
}.registerChild()

/* ------------------------------------------------------------------------- */
/* ZStack                                                                     */
/* ------------------------------------------------------------------------- */

fun ZStack(
    alignment: Alignment? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.ZSTACK, childrenOf(content).toList()) { node, _ ->
    if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
}.registerChild()

fun ZStack(
    alignment: Signal<Alignment>,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.ZSTACK, childrenOf(content).toList()) { node, _ ->
    node.property(Properties.ALIGNMENT, alignment)
}.registerChild()

/* ------------------------------------------------------------------------- */
/* Grid / GridRow                                                            */
/* ------------------------------------------------------------------------- */

fun Grid(
    columns: Int? = null,
    rows: Int? = null,
    tracks: List<GridItem>? = null,
    alignment: Alignment? = null,
    spacing: Float? = null,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.GRID, childrenOf(content).toList()) { node, _ ->
    if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
    if (spacing != null) node.property(Properties.SPACING, Signals.constant(spacing))
    if (tracks != null) node.property(Properties.GRID_TRACKS, Signals.constant(gridTracks(tracks)))
    if (columns != null) node.property(Properties.GRID_COLUMNS, Signals.constant(columns))
    if (rows != null) node.property(Properties.GRID_ROWS, Signals.constant(rows))
}.registerChild()

fun GridRow(content: PathlandScope.() -> Unit = {}): View =
    coreView(Components.GRID_ROW, childrenOf(content).toList()).registerChild()

/* ------------------------------------------------------------------------- */
/* ScrollView                                                                 */
/* ------------------------------------------------------------------------- */

fun ScrollView(
    axis: ScrollAxis = ScrollAxis.VERTICAL,
    content: PathlandScope.() -> Unit = {},
): View = coreView(Components.SCROLLVIEW, childrenOf(content).toList()) { node, _ ->
    if (axis != ScrollAxis.VERTICAL) node.property(Properties.SCROLL_AXIS, Signals.constant(axis))
}.registerChild()

/* ------------------------------------------------------------------------- */
/* Lazy stacks / grids                                                        */
/* ------------------------------------------------------------------------- */

fun LazyVStack(
    alignment: HorizontalAlignment? = null,
    spacing: Float? = null,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit = {},
): View = lazyVStack(
    alignment = alignment?.let { Signals.constant(it) },
    spacingSignal = null,
    spacingValue = spacing,
    pin = pin,
    onVisibleRange = onVisibleRange,
    selection = selection,
    content = content,
)

fun LazyVStack(
    spacing: Int,
    alignment: HorizontalAlignment? = null,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit = {},
): View = LazyVStack(
    alignment = alignment,
    spacing = spacing.toFloat(),
    pin = pin,
    onVisibleRange = onVisibleRange,
    selection = selection,
    content = content,
)

fun LazyVStack(
    spacing: Signal<Float>,
    alignment: HorizontalAlignment? = null,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit = {},
): View = lazyVStack(
    alignment = alignment?.let { Signals.constant(it) },
    spacingSignal = spacing,
    spacingValue = null,
    pin = pin,
    onVisibleRange = onVisibleRange,
    selection = selection,
    content = content,
)

fun LazyHStack(
    alignment: VerticalAlignment? = null,
    spacing: Float? = null,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit = {},
): View = lazyHStack(
    alignment = alignment?.let { Signals.constant(it) },
    spacingSignal = null,
    spacingValue = spacing,
    pin = pin,
    onVisibleRange = onVisibleRange,
    selection = selection,
    content = content,
)

fun LazyHStack(
    spacing: Int,
    alignment: VerticalAlignment? = null,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit = {},
): View = LazyHStack(
    alignment = alignment,
    spacing = spacing.toFloat(),
    pin = pin,
    onVisibleRange = onVisibleRange,
    selection = selection,
    content = content,
)

fun LazyHStack(
    spacing: Signal<Float>,
    alignment: VerticalAlignment? = null,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit = {},
): View = lazyHStack(
    alignment = alignment?.let { Signals.constant(it) },
    spacingSignal = spacing,
    spacingValue = null,
    pin = pin,
    onVisibleRange = onVisibleRange,
    selection = selection,
    content = content,
)

fun LazyVGrid(
    columns: Int? = null,
    tracks: List<GridItem>? = null,
    alignment: Alignment? = null,
    spacing: Float? = null,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit = {},
): View {
    val children = collectChildren(content)
    val data = children.singleOrNull() as? ForEachView<*>
    val adaptive = hasAdaptiveTracks(tracks)
    if (selection != null) {
        require(data != null) { lazySelectionRequiresForEach("LazyVGrid") }
        require(!adaptive) { adaptiveSelectionError() }
    }
    val trackCount = gridTrackCount(tracks, columns, adaptive)
    return if (data != null) {
        LazyGridWindowView(
            component = Components.LAZY_VGRID,
            vertical = true,
            data = data,
            tracks = trackCount,
            alignment = alignment?.let { Signals.constant(it) },
            spacingSignal = null,
            spacingValue = spacing,
            gridTracks = tracks?.let { gridTracks(it) },
            pin = pin,
            visibleRangeListener = onVisibleRange,
            selection = selection,
        ).registerChild()
    } else {
        coreView(Components.LAZY_VGRID, children) { node, _ ->
            if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
            if (spacing != null) node.property(Properties.SPACING, Signals.constant(spacing))
            if (tracks != null) node.property(Properties.GRID_TRACKS, Signals.constant(gridTracks(tracks)))
            if (columns != null) node.property(Properties.GRID_COLUMNS, Signals.constant(columns))
        }.registerChild()
    }
}

fun LazyHGrid(
    rows: Int? = null,
    tracks: List<GridItem>? = null,
    alignment: Alignment? = null,
    spacing: Float? = null,
    pin: Signal<Int?>? = null,
    onVisibleRange: ((Int, Int) -> Unit)? = null,
    selection: LazySelection? = null,
    content: PathlandScope.() -> Unit = {},
): View {
    val children = collectChildren(content)
    val data = children.singleOrNull() as? ForEachView<*>
    val adaptive = hasAdaptiveTracks(tracks)
    if (selection != null) {
        require(data != null) { lazySelectionRequiresForEach("LazyHGrid") }
        require(!adaptive) { adaptiveSelectionError() }
    }
    val trackCount = gridTrackCount(tracks, rows, adaptive)
    return if (data != null) {
        LazyGridWindowView(
            component = Components.LAZY_HGRID,
            vertical = false,
            data = data,
            tracks = trackCount,
            alignment = alignment?.let { Signals.constant(it) },
            spacingSignal = null,
            spacingValue = spacing,
            gridTracks = tracks?.let { gridTracks(it) },
            pin = pin,
            visibleRangeListener = onVisibleRange,
            selection = selection,
        ).registerChild()
    } else {
        coreView(Components.LAZY_HGRID, children) { node, _ ->
            if (alignment != null) node.property(Properties.ALIGNMENT, Signals.constant(alignment))
            if (spacing != null) node.property(Properties.SPACING, Signals.constant(spacing))
            if (tracks != null) node.property(Properties.GRID_TRACKS, Signals.constant(gridTracks(tracks)))
            if (rows != null) node.property(Properties.GRID_ROWS, Signals.constant(rows))
        }.registerChild()
    }
}

private fun hasAdaptiveTracks(tracks: List<GridItem>?): Boolean =
    tracks?.any { it.token.startsWith("adaptive:") } == true

private fun gridTrackCount(tracks: List<GridItem>?, count: Int?, adaptive: Boolean): Int =
    if (tracks != null && !adaptive && tracks.isNotEmpty()) tracks.size else count ?: 1

private fun adaptiveSelectionError(): String =
    "LazySelection requires a concrete track count; adaptive GridItem tracks are not " +
        "supported for selectable lazy grids yet"

private fun lazySelectionRequiresForEach(container: String): String =
    "$container with selection requires exactly one ForEach data source"

internal fun gridTracks(tracks: List<GridItem>): String = tracks.joinToString(",") { it.token }

/* ------------------------------------------------------------------------- */
/* ViewThatFits / Fit                                                         */
/* ------------------------------------------------------------------------- */

/**
 * A `ViewThatFits` candidate: a view plus the minimum width at which it is
 * selected. Candidates are ordered by ascending threshold.
 */
data class FitCandidate(val view: View, val minWidth: Float = 0f)

/** A candidate with an explicit minimum width. */
fun Fit(view: View, minWidth: Float = 0f): FitCandidate {
    // A candidate view constructed inside the enclosing builder block has already
    // auto-registered there; it belongs to the fit slot instead.
    ViewScopes.unregister(view)
    return FitCandidate(view, minWidth)
}

/** A candidate whose subtree is built in an isolated block (no outer child leak). */
fun Fit(minWidth: Float = 0f, content: PathlandScope.() -> Unit): FitCandidate {
    val children = collectChildren(content)
    val view = when (children.size) {
        0 -> groupView(emptyList())
        1 -> children[0]
        else -> groupView(children)
    }
    return FitCandidate(view, minWidth)
}

/** A `VIEW_THAT_FITS` slot: renders one selected candidate and reports `FIT_CHANGED`. */
private class FitSlot(private val fits: List<FitCandidate>) : View {
    private val fitIndex = Signals.signal(0)
    private val fitReported = Signals.signal(false)

    override fun renderNode(env: Environment): PathlandNode {
        val node = PathlandNode(Components.VIEW_THAT_FITS)
        node.properties[Properties.FIT_QUERY] = FloatArray(fits.size) { fits[it].minWidth }
        val hint = Emitter.current()?.currentSlotOldFitSelection()
        if (hint != null && hint != fitIndex.get()) {
            Signals.untracked { fitIndex.set(hint); null }
        }
        val index = fitIndex.get().coerceIn(0, (fits.size - 1).coerceAtLeast(0))
        node.fitSelection = index
        node.fitReported = fitReported.get()
        node.fitInput = Consumer { incoming ->
            if (incoming != null && incoming in fits.indices) {
                node.fitReported = true
                node.fitSelection = incoming
                fitIndex.set(incoming)
                fitReported.set(true)
            }
        }
        if (PathlandNode.SNAPSHOT_EMISSION.get() && !fitReported.get()) {
            fits.forEach { node.children.add(it.view.render(env)) }
        } else {
            fits.getOrNull(index)?.let { node.children.add(it.view.render(env)) }
        }
        return node
    }
}

private fun viewThatFits(fits: Array<FitCandidate>): View {
    val sorted = fits.sortedBy { it.minWidth }
    for (i in sorted.indices) {
        for (j in i + 1 until sorted.size) {
            check(sorted[i].view !== sorted[j].view) {
                "a View instance can be used as the candidate of at most one ViewThatFits Fit"
            }
        }
    }
    return FitSlot(sorted).registerChild()
}

/** The first candidate that fits the available width (SwiftUI `ViewThatFits`). */
fun ViewThatFits(content: PathlandScope.() -> Unit): View =
    viewThatFits(childrenOf(content).map { Fit(it) }.toTypedArray())

/** The first candidate that fits, with explicit min-width thresholds. */
fun ViewThatFits(vararg fits: FitCandidate): View = viewThatFits(arrayOf(*fits))

/* ------------------------------------------------------------------------- */
/* ProxyView                                                                  */
/* ------------------------------------------------------------------------- */

@JvmOverloads
fun ProxyView(
    endpoint: String,
    route: String = "/",
    credential: String? = null,
    ssrSnapshot: Boolean = true,
): View = coreView(Components.PROXY_VIEW) { node, _ ->
    node.proxyConfig = ProxyConfig(endpoint, route, credential, ssrSnapshot)
}.registerChild()
