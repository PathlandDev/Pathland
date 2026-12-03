package dev.pathland.view.dsl

import dev.pathland.view.core.Environment
import dev.pathland.view.core.Keys
import dev.pathland.view.core.Roles
import dev.pathland.view.core.View
import dev.pathland.view.core.signal.WritableSignal
import dev.pathland.view.engine.KeyEvent
import dev.pathland.view.engine.PathlandNode

private const val STATE_NORMAL = 0
private const val STATE_SELECTED = 4

/** The navigation shape of a lazy container using [LazySelection]. */
internal enum class LazySelectionKind { STACK, GRID }

/** Geometry a [LazySelection] needs to map item indices onto lazy-window units. */
internal data class LazySelectionGeometry(
    val kind: LazySelectionKind,
    val vertical: Boolean,
    val tracks: Int,
)

/**
 * @ref spec/DSL.md#virtualized-lists-lazyvstack--lazyhstack [implements] — LazySelection
 *
 * App-owned selection and keyboard-focus policy for a lazy container.
 *
 * The app supplies the selected item index and the native focus flag (hoisted so
 * it survives `ViewThatFits` swaps). The component supplies the roving tab stop,
 * tap-to-select, arrow/Home/End/Enter navigation, and keyboard reveal requests.
 * Selection does not auto-pin an offscreen row: the lazy window materializes it
 * only while the window covers it, so scrolling never emits an O(gap) prefix.
 * It emits the existing focus/key opcodes; scrolling a selection into view uses
 * `META::SCROLL_TO_ITEM`.
 *
 * `selectedIndex` is an item index, including for grids. Grid geometry is
 * supplied by the lazy container, so the same object works for stacks and grids.
 */
class LazySelection(
    val selectedIndex: WritableSignal<Int>,
    val focusState: WritableSignal<Boolean>,
    val onActivate: (Int) -> Unit = {},
    /** Called after a tap selects and focuses [index]; use it for click-to-activate. */
    val onTap: ((Int) -> Unit)? = null,
    /** Handles keys not consumed by navigation or Enter; return true to consume. */
    val onKeyDown: ((Int, KeyEvent) -> Boolean)? = null,
) {

    /** One-shot keyboard reveal request consumed by the lazy container. */
    private var revealPending: Int? = null

    internal fun consumeReveal(): Int? {
        val pending = revealPending
        revealPending = null
        return pending
    }

    internal fun onContainerFocusChanged(gained: Boolean) {
        if (gained) {
            focusState.set(true)
        } else if (focusState.get()) {
            focusState.set(false)
        }
    }

    internal fun handleContainerKey(
        key: KeyEvent,
        geometry: LazySelectionGeometry,
        itemCount: Int,
    ): Boolean = handleKey(selectedIndex.get(), key, geometry, itemCount, onKeyDown)

    internal fun decorate(
        index: Int,
        content: View,
        geometry: LazySelectionGeometry,
        itemCount: Int,
    ): View = object : View {
        override fun renderNode(env: Environment): PathlandNode {
            // Reads are direct so the row's render computation (owned by its
            // render scope) re-runs on selection changes; no per-row computed
            // signal is left rooted in the long-lived app signals.
            val isSelected = selectedIndex.get() == index
            val tapAction = onTap
            var row: View = content
                .accessibilityState(if (isSelected) STATE_SELECTED else STATE_NORMAL)
                .onTapGesture {
                    selectedIndex.set(index)
                    focusState.set(true)
                    tapAction?.invoke(index)
                }
            if (geometry.kind == LazySelectionKind.STACK) {
                row = row.accessibilityRole(Roles.LIST_ITEM)
            }
            return row.renderNode(env)
        }
    }

    private fun handleKey(
        index: Int,
        key: KeyEvent,
        geometry: LazySelectionGeometry,
        itemCount: Int,
        keyAction: ((Int, KeyEvent) -> Boolean)?,
    ): Boolean {
        val next = nextIndex(index, key.keyCode, itemCount, geometry)
        if (next != null) {
            if (next != index) {
                revealPending = next
                selectedIndex.set(next)
            }
            focusState.set(true)
            return true
        }
        if (key.keyCode == Keys.ENTER) {
            onActivate(index)
            return true
        }
        return keyAction?.invoke(index, key) ?: false
    }

    private fun nextIndex(
        index: Int,
        keyCode: Int,
        itemCount: Int,
        geometry: LazySelectionGeometry,
    ): Int? {
        if (itemCount <= 0) return null
        val tracks = geometry.tracks.coerceAtLeast(1)
        if (keyCode == Keys.HOME) return 0
        if (keyCode == Keys.END) return itemCount - 1

        return when (geometry.kind) {
            LazySelectionKind.STACK -> when {
                geometry.vertical && keyCode == Keys.ARROW_UP ->
                    (index - 1).coerceAtLeast(0)
                geometry.vertical && keyCode == Keys.ARROW_DOWN ->
                    (index + 1).coerceAtMost(itemCount - 1)
                !geometry.vertical && keyCode == Keys.ARROW_LEFT ->
                    (index - 1).coerceAtLeast(0)
                !geometry.vertical && keyCode == Keys.ARROW_RIGHT ->
                    (index + 1).coerceAtMost(itemCount - 1)
                else -> null
            }
            LazySelectionKind.GRID -> if (geometry.vertical) {
                when (keyCode) {
                    Keys.ARROW_UP -> if (index - tracks >= 0) index - tracks else index
                    Keys.ARROW_DOWN -> if (index + tracks < itemCount) index + tracks else index
                    Keys.ARROW_LEFT -> if (index % tracks != 0) index - 1 else index
                    Keys.ARROW_RIGHT ->
                        if (index % tracks != tracks - 1 && index + 1 < itemCount) index + 1 else index
                    else -> null
                }
            } else {
                when (keyCode) {
                    Keys.ARROW_LEFT -> if (index - tracks >= 0) index - tracks else index
                    Keys.ARROW_RIGHT -> if (index + tracks < itemCount) index + tracks else index
                    Keys.ARROW_UP -> if (index % tracks != 0) index - 1 else index
                    Keys.ARROW_DOWN ->
                        if (index % tracks != tracks - 1 && index + 1 < itemCount) index + 1 else index
                    else -> null
                }
            }
        }
    }
}
