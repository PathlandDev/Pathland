package dev.pathland.view.core.signal

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class SignalScopeTest {

    @Test
    fun scopeDisposesComputedFromProducerConsumers() {
        val source = Signals.signal(0)
        val sourceNode = source as WritableSignalImpl<*>
        val scope = SignalScope()
        val computed = SignalScope.with(scope) {
            Signals.computed { source.get() + 1 }
        } as ComputedSignal<Int>

        assertEquals(1, computed.get())
        assertTrue(sourceNode.consumers.contains(computed))

        scope.dispose()
        assertFalse(sourceNode.consumers.contains(computed))
        assertThrows(IllegalStateException::class.java) { computed.get() }
    }

    @Test
    fun scopeDisposesEffect() {
        val source = Signals.signal(0)
        val sourceNode = source as WritableSignalImpl<*>
        val scope = SignalScope()
        val effect = SignalScope.with(scope) {
            Signals.effect { source.get() }
        } as Effect

        assertTrue(sourceNode.consumers.contains(effect))
        scope.dispose()
        assertFalse(sourceNode.consumers.contains(effect))
    }

    @Test
    fun trackedDestroyDisposesItsComputed() {
        val source = Signals.signal(0)
        val sourceNode = source as WritableSignalImpl<*>
        val tracked = Signals.tracked({ source.get() }, {})

        assertTrue(sourceNode.consumers.contains(tracked.computed))
        tracked.destroy()
        assertFalse(sourceNode.consumers.contains(tracked.computed))
    }
}
