package dev.pathland.view.dsl

import dev.pathland.core.transport.FrameOpcodeSink
import dev.pathland.view.core.Environment
import dev.pathland.view.core.View
import dev.pathland.view.core.signal.Signal
import dev.pathland.view.core.signal.Signals
import dev.pathland.view.core.signal.WritableSignalImpl
import dev.pathland.view.engine.Emitter
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

/**
 * Scrolling a large lazy list must not retain per-row computed signals. Without
 * render-scoped disposal every row render leaves a computed rooted in the app
 * signal's consumers list, growing for the session's life.
 */
class LazyRenderLifetimeTest {

    private class Row(private val app: Signal<Int>, private val index: Int) : Component() {
        override fun body(): View {
            val value = computed { app.get() + index }
            return Text("${value.get()}")
        }
    }

    @Test
    fun scrollingDoesNotRetainPerRowComputedSignals() {
        val app = Signals.signal(0)
        val appNode = app as WritableSignalImpl<*>
        val sink = FrameOpcodeSink()
        val emitter = Emitter(sink)
        val result = emitter.mount(
            LazyVStack(spacing = 0f) {
                ForEach((0 until 10_000).toList(), itemExtent = 20f) { _, index ->
                    Row(app, index)
                }
            },
            Environment.DEFAULT,
        )
        sink.frame()
        val range = result.visibleRanges()[result.rootId()]!!
        val initialConsumers = appNode.consumers.size

        // Long incremental scroll: without disposal this grows by a window of
        // row graphs per report (thousands here); render scopes keep it bounded
        // to the current window/prefetch.
        for (start in 0..1_900 step 10) {
            Thread.sleep(1)
            range.onVisibleRange(start, 10)
            sink.frame()
        }

        val consumers = appNode.consumers.size
        assertTrue(
            consumers < 150,
            "per-row computed signals must be disposed (initial=$initialConsumers, after scroll=$consumers)",
        )
    }
}
