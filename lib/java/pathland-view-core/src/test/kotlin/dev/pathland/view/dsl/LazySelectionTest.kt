package dev.pathland.view.dsl

import dev.pathland.core.protocol.Categories
import dev.pathland.core.protocol.Commands
import dev.pathland.core.protocol.Properties
import dev.pathland.core.transport.Event
import dev.pathland.core.transport.FrameOpcodeSink
import dev.pathland.core.transport.ProtocolFrame
import dev.pathland.view.core.Environment
import dev.pathland.view.core.Keys
import dev.pathland.view.core.Roles
import dev.pathland.view.core.View
import dev.pathland.view.engine.Emitter
import dev.pathland.view.engine.InputDispatcher
import dev.pathland.view.engine.RenderResult
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class LazySelectionTest {

    private data class Mounted(val sink: FrameOpcodeSink, val result: RenderResult)

    private fun mount(root: View): Mounted {
        val sink = FrameOpcodeSink()
        val result = Emitter(sink).mount(root, Environment.DEFAULT)
        return Mounted(sink, result)
    }

    private fun focusOps(frame: ProtocolFrame) =
        frame.opcodes().filter {
            it.category() == Categories.META && it.command() == Commands.Meta.SET_FOCUS
        }

    private fun focusedId(frame: ProtocolFrame): Int? =
        focusOps(frame).lastOrNull { it.b() != 0 }?.a()

    private fun focusableIds(frame: ProtocolFrame): List<Int> =
        frame.opcodes().filter {
            it.category() == Categories.PARAMETER &&
                it.command() == Commands.Parameter.SET_PROPERTY &&
                (it.b() and 0xffff) == Properties.EVENT_LISTENERS &&
                (it.c() and Commands.Listeners.FOCUS) != 0
        }.map { it.a() }.distinct()

    private fun texts(frame: ProtocolFrame): List<String> =
        frame.opcodes().filter {
            it.category() == Categories.PARAMETER && it.command() == Commands.Parameter.SET_TEXT
        }.map { frame.stringAt(it.b()) }

    private fun scrollOps(frame: ProtocolFrame) =
        frame.opcodes().filter {
            it.category() == Categories.META && it.command() == Commands.Meta.SCROLL_TO_ITEM
        }

    private fun key(dispatcher: InputDispatcher, id: Int, code: Int) {
        dispatcher.dispatch(Event.keyDown(id, code, 0, 0))
    }

    @Test
    fun stackSelectionGatesFocusAndNavigates() {
        val selected = signal(0)
        val focus = signal(false)
        var tapped = -1
        var activated = -1
        val mounted = mount(
            LazyVStack(
                spacing = 0f,
                selection = LazySelection(
                    selectedIndex = selected,
                    focusState = focus,
                    onActivate = { activated = it },
                    onTap = { tapped = it },
                ),
            ) {
                ForEach((0 until 30).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val dispatcher = InputDispatcher(mounted.result, signal("/"))
        val containerId = mounted.result.rootId()

        val initial = mounted.sink.frame()
        assertTrue(focusOps(initial).isEmpty(), "selection does not steal focus at mount")
        assertEquals(listOf(containerId), focusableIds(initial), "the lazy container is one roving tab stop")

        focus.value = true
        val request = focusOps(mounted.sink.frame()).single()
        assertEquals(1, request.b())
        assertEquals(containerId, request.a())

        mounted.result.tapActions().values.toList()[2].run()
        assertEquals(tapped, selected.value, "tap reports the selected index")
        assertTrue(tapped >= 0)
        assertTrue(focus.value)

        key(dispatcher, containerId, Keys.ENTER)
        assertEquals(tapped, activated)

        key(dispatcher, containerId, Keys.ARROW_DOWN)
        assertEquals(tapped + 1, selected.value)
        key(dispatcher, containerId, Keys.END)
        assertEquals(29, selected.value)
        key(dispatcher, containerId, Keys.HOME)
        assertEquals(0, selected.value)

        focus.value = false
        selected.value = 0
        mounted.result.visibleRanges()[mounted.result.rootId()]!!.onVisibleRange(10, 5)
        assertEquals(0, selected.value, "scrolling does not change the selection")
        assertTrue(focusOps(mounted.sink.frame()).isEmpty(), "unfocused scroll does not focus")
    }

    @Test
    fun keyboardSelectionBeyondTheWindowScrollsInsteadOfMaterializingTheGap() {
        val selected = signal(0)
        val focus = signal(true)
        val mounted = mount(
            LazyVStack(
                spacing = 0f,
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 100).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val dispatcher = InputDispatcher(mounted.result, signal("/"))
        val containerId = mounted.result.rootId()
        mounted.sink.frame()

        key(dispatcher, containerId, Keys.END)
        assertEquals(99, selected.value)

        val frame = mounted.sink.frame()
        val scroll = scrollOps(frame).single()
        assertEquals(containerId, scroll.a(), "scroll target is the lazy container")
        assertEquals(99, scroll.b(), "scroll target index")
        val firstIndex = frame.opcodes().first {
            it.category() == Categories.PARAMETER &&
                it.command() == Commands.Parameter.SET_PROPERTY &&
                (it.b() and 0xffff) == Properties.FIRST_ITEM_INDEX
        }.c()
        assertTrue(firstIndex >= 50, "the window jumps to the target, first=$firstIndex")
        assertTrue(focusOps(frame).isEmpty(), "reveal does not move focus to an individual row")
    }

    @Test
    fun keyboardSelectionInsideTheWindowRequestsANearestReveal() {
        val selected = signal(0)
        val focus = signal(true)
        val mounted = mount(
            LazyVStack(
                spacing = 0f,
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 100).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val dispatcher = InputDispatcher(mounted.result, signal("/"))
        val containerId = mounted.result.rootId()
        mounted.sink.frame()

        key(dispatcher, containerId, Keys.ARROW_DOWN)
        assertEquals(1, selected.value)
        val frame = mounted.sink.frame()
        val scroll = scrollOps(frame).single()
        assertEquals(1, scroll.b(), "the nearest reveal targets the selected item")
    }

    @Test
    fun scrollingDoesNotPinAFarSelectionOrMaterializeTheGap() {
        val selected = signal(0)
        val focus = signal(true)
        val mounted = mount(
            LazyVStack(
                spacing = 0f,
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 1000).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        mounted.sink.frame()
        val range = mounted.result.visibleRanges()[mounted.result.rootId()]!!

        // Establish a calm report at the top, then scroll far while the list is
        // focused and row 0 is selected.
        range.onVisibleRange(0, 10)
        mounted.sink.frame()
        Thread.sleep(2)
        range.onVisibleRange(500, 10)
        val far = mounted.sink.frame()
        assertTrue(
            texts(far).none { it == "0" },
            "the selected row must not be pinned offscreen, texts=${texts(far)}",
        )
        val first = far.opcodes().firstOrNull {
            it.category() == Categories.PARAMETER &&
                it.command() == Commands.Parameter.SET_PROPERTY &&
                (it.b() and 0xffff) == Properties.FIRST_ITEM_INDEX
        }?.c()
        assertTrue(first == null || first >= 400, "the window must not start at the selected row, first=$first")

        // Returning to the top re-materializes and re-selects the same row.
        Thread.sleep(2)
        range.onVisibleRange(0, 10)
        val top = mounted.sink.frame()
        assertTrue(texts(top).contains("0"), "the selected row must return when mounted, texts=${texts(top)}")
        assertEquals(0, selected.value, "scrolling never changes the selection")
    }

    @Test
    fun twoFarKeyboardJumpsReconcileWithoutDuplicateIds() {
        val selected = signal(0)
        val focus = signal(true)
        val mounted = mount(
            LazyVStack(
                spacing = 0f,
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 1000).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val dispatcher = InputDispatcher(mounted.result, signal("/"))
        val containerId = mounted.result.rootId()
        mounted.sink.frame()

        key(dispatcher, containerId, Keys.END)
        assertEquals(999, selected.value)
        mounted.sink.frame()

        // A second far jump must not reconcile a partially assigned tree.
        key(dispatcher, containerId, Keys.HOME)
        assertEquals(0, selected.value)
        val homeFrame = mounted.sink.frame()
        assertEquals(0, scrollOps(homeFrame).single().b())
        assertTrue(focusOps(homeFrame).isEmpty(), "focus stays on the lazy container")
    }

    @Test
    fun gridKeyboardEndScrollsToTheSelectedCell() {
        val selected = signal(0)
        val focus = signal(true)
        val mounted = mount(
            LazyVGrid(
                columns = 3,
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 100).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val dispatcher = InputDispatcher(mounted.result, signal("/"))
        val containerId = mounted.result.rootId()
        mounted.sink.frame()

        key(dispatcher, containerId, Keys.END)
        assertEquals(99, selected.value)

        val frame = mounted.sink.frame()
        val scroll = scrollOps(frame).single()
        assertEquals(containerId, scroll.a(), "scroll target is the lazy grid")
        assertEquals(99, scroll.b(), "scroll target item")
        assertTrue(focusOps(frame).isEmpty(), "reveal does not move focus to an individual cell")
    }

    @Test
    fun horizontalStackUsesLeftAndRight() {
        val selected = signal(0)
        val focus = signal(true)
        val mounted = mount(
            LazyHStack(
                spacing = 0f,
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 10).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val dispatcher = InputDispatcher(mounted.result, signal("/"))
        val containerId = mounted.result.rootId()

        key(dispatcher, containerId, Keys.ARROW_RIGHT)
        assertEquals(1, selected.value)
        key(dispatcher, containerId, Keys.ARROW_LEFT)
        assertEquals(0, selected.value)
        key(dispatcher, containerId, Keys.ARROW_LEFT)
        assertEquals(0, selected.value, "stop at left edge")
    }

    @Test
    fun verticalGridNavigatesByRowAndStopsAtEdges() {
        val selected = signal(4)
        val focus = signal(true)
        val mounted = mount(
            LazyVGrid(
                columns = 3,
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 100).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val dispatcher = InputDispatcher(mounted.result, signal("/"))
        val containerId = mounted.result.rootId()

        key(dispatcher, containerId, Keys.ARROW_DOWN)
        assertEquals(7, selected.value)
        key(dispatcher, containerId, Keys.ARROW_RIGHT)
        assertEquals(8, selected.value)
        key(dispatcher, containerId, Keys.ARROW_RIGHT)
        assertEquals(8, selected.value, "stop at the row edge")
        key(dispatcher, containerId, Keys.ARROW_LEFT)
        assertEquals(7, selected.value)
        key(dispatcher, containerId, Keys.END)
        assertEquals(99, selected.value)
        key(dispatcher, containerId, Keys.ARROW_DOWN)
        assertEquals(99, selected.value, "stop at the last row")

        focus.value = false
        selected.value = 0
        mounted.result.visibleRanges()[mounted.result.rootId()]!!.onVisibleRange(10, 2)
        assertEquals(0, selected.value, "scrolling does not change the selection")
        assertTrue(focusOps(mounted.sink.frame()).isEmpty(), "unfocused scroll does not focus")

        val pinned = mount(
            LazyVGrid(
                columns = 3,
                pin = signal(94),
            ) {
                ForEach((0 until 100).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        assertTrue(texts(pinned.sink.frame()).contains("94"), "an explicit near pin is honored")
    }

    @Test
    fun horizontalGridNavigatesByColumnAndStopsAtEdges() {
        val selected = signal(2)
        val focus = signal(true)
        val mounted = mount(
            LazyHGrid(
                rows = 2,
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 100).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val dispatcher = InputDispatcher(mounted.result, signal("/"))
        val containerId = mounted.result.rootId()

        key(dispatcher, containerId, Keys.ARROW_RIGHT)
        assertEquals(4, selected.value)
        key(dispatcher, containerId, Keys.ARROW_DOWN)
        assertEquals(5, selected.value)
        key(dispatcher, containerId, Keys.ARROW_DOWN)
        assertEquals(5, selected.value, "stop at the column edge")
        key(dispatcher, containerId, Keys.ARROW_LEFT)
        assertEquals(3, selected.value)
        key(dispatcher, containerId, Keys.END)
        assertEquals(99, selected.value)
        key(dispatcher, containerId, Keys.ARROW_RIGHT)
        assertEquals(99, selected.value, "stop at the last column")

        selected.value = 99
        assertTrue(texts(mounted.sink.frame()).contains("99"), "selected column unit is pinned")

        focus.value = false
        selected.value = 0
        mounted.result.visibleRanges()[mounted.result.rootId()]!!.onVisibleRange(5, 2)
        assertEquals(0, selected.value, "scrolling does not change the selection")
        assertTrue(focusOps(mounted.sink.frame()).isEmpty(), "unfocused scroll does not focus")
    }

    @Test
    fun gridTracksUseTheirConcreteSizeForSelectionNavigation() {
        val selected = signal(0)
        val focus = signal(true)
        val mounted = mount(
            LazyVGrid(
                tracks = listOf(GridItem.fixed(20f), GridItem.fixed(20f)),
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 10).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val dispatcher = InputDispatcher(mounted.result, signal("/"))
        val containerId = mounted.result.rootId()
        key(dispatcher, containerId, Keys.ARROW_DOWN)
        assertEquals(2, selected.value)
    }

    @Test
    fun adaptiveGridTracksRejectSelection() {
        assertThrows(IllegalArgumentException::class.java) {
            LazyVGrid(
                tracks = listOf(GridItem.adaptive(80f)),
                selection = LazySelection(signal(0), signal(false)),
            ) {
                ForEach((0 until 10).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            }
        }
    }

    @Test
    fun aFarExplicitPinIsIgnored() {
        val mounted = mount(
            LazyVStack(spacing = 0f, pin = signal(950)) {
                ForEach((0 until 1_000).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val frame = mounted.sink.frame()
        assertTrue(texts(frame).contains("0"), "the window stays at the visible range")
        assertTrue(
            texts(frame).none { it == "950" },
            "a pin beyond one window span is ignored, texts=${texts(frame)}",
        )
    }

    @Test
    fun scrollingFocusedSelectionOffscreenDoesNotRefocusOrReveal() {
        val selected = signal(0)
        val focus = signal(true)
        val mounted = mount(
            LazyVStack(
                spacing = 0f,
                selection = LazySelection(selected, focus),
            ) {
                ForEach((0 until 1_000).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val containerId = mounted.result.rootId()
        val initial = mounted.sink.frame()
        assertEquals(containerId, focusedId(initial), "the lazy container owns focus")

        val range = mounted.result.visibleRanges()[containerId]!!
        range.onVisibleRange(500, 10)
        val frame = mounted.sink.frame()
        assertTrue(focusOps(frame).isEmpty(), "scrolling must not re-request row focus")
        assertTrue(scrollOps(frame).isEmpty(), "scrolling must not reveal the selected row")
        assertTrue(texts(frame).none { it == "0" }, "the offscreen selected row stays unmounted")
        assertEquals(0, selected.value, "scrolling never changes the selection")
        assertTrue(focus.value, "the selector remains focused")
    }

    @Test
    fun stackSelectionExposesListAndSelectedRowState() {
        val mounted = mount(
            LazyVStack(
                spacing = 0f,
                selection = LazySelection(signal(0), signal(false)),
            ) {
                ForEach((0 until 10).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            },
        )
        val frame = mounted.sink.frame()
        val rootId = mounted.result.rootId()
        fun property(nodeId: Int, property: Int): Int? =
            frame.opcodes().firstOrNull {
                it.category() == Categories.PARAMETER &&
                    it.command() == Commands.Parameter.SET_PROPERTY &&
                    it.a() == nodeId &&
                    (it.b() and 0xffff) == property
            }?.c()
        assertEquals(
            Roles.LIST.toFloat().toRawBits(),
            property(rootId, Properties.ROLE),
            "the lazy selector is a list",
        )
        val selectedRow = frame.opcodes().first {
            it.category() == Categories.PARAMETER &&
                it.command() == Commands.Parameter.SET_TEXT &&
                frame.stringAt(it.b()) == "0"
        }.a()
        assertEquals(
            Roles.LIST_ITEM.toFloat().toRawBits(),
            property(selectedRow, Properties.ROLE),
            "rows are list items",
        )
        assertEquals(
            4f.toRawBits(),
            property(selectedRow, Properties.STATE),
            "the selected row exposes the selected state",
        )
    }

    @Test
    fun selectionAndExplicitPinAreMutuallyExclusive() {
        assertThrows(IllegalArgumentException::class.java) {
            LazyVStack(
                spacing = 0f,
                pin = signal(1),
                selection = LazySelection(signal(0), signal(false)),
            ) {
                ForEach((0 until 10).toList(), itemExtent = 20f) { _, index ->
                    Text("$index")
                }
            }
        }
    }

    @Test
    fun selectionRequiresASingleForEachDataSource() {
        assertThrows(IllegalArgumentException::class.java) {
            LazyVStack(
                spacing = 0f,
                selection = LazySelection(signal(0), signal(false)),
            ) {
                Text("eager")
            }
        }
    }
}
