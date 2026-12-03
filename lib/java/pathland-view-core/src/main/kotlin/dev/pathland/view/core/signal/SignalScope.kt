package dev.pathland.view.core.signal

import java.util.ArrayDeque

/**
 * Owns reactive nodes created during one render pass. The emitter installs a
 * scope around a view slot's render; computed signals and effects created by
 * that render are disposed when the scope is disposed (the next render or the
 * slot's destruction), so evicted rows do not stay rooted in long-lived
 * producer `consumers` lists.
 *
 * Triggered by scrolling a large lazy list: per-row `computed` signals and
 * per-render tracked computations otherwise accumulate for the session's life.
 */
internal class SignalScope {
    private val computeds = ArrayList<ComputedSignal<*>>()
    private val effects = ArrayList<Effect>()

    fun <T> own(computed: ComputedSignal<T>): ComputedSignal<T> {
        computeds.add(computed)
        return computed
    }

    fun own(effect: Effect): Effect {
        effects.add(effect)
        return effect
    }

    fun dispose() {
        // Effects first: they are consumers of the computeds and must detach
        // before the producers are reset. Reverse creation order also disposes
        // downstream computeds before their upstream dependencies.
        for (i in effects.indices.reversed()) effects[i].destroy()
        effects.clear()
        for (i in computeds.indices.reversed()) computeds[i].dispose()
        computeds.clear()
    }

    companion object {
        private val STACK: ThreadLocal<ArrayDeque<SignalScope>> =
            ThreadLocal.withInitial { ArrayDeque() }

        fun current(): SignalScope? = STACK.get().peekLast()

        fun <T> with(scope: SignalScope, block: () -> T): T {
            val stack = STACK.get()
            stack.addLast(scope)
            try {
                return block()
            } finally {
                stack.removeLast()
            }
        }
    }
}
