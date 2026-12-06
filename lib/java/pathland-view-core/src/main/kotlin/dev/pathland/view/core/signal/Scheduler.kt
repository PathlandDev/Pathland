package dev.pathland.view.core.signal

import java.util.ArrayDeque

/**
 * Synchronous effect scheduler: the outermost signal write flushes effects to
 * quiescence before returning.
 *
 * Nested writes are folded into the same flush; this keeps signal reads/writes
 * and effect execution on the session thread in a deterministic order.
 *
 * [batch] defers the flush until the outermost batch ends, so a multi-signal
 * update (e.g. a data-source page arriving) renders once instead of once per
 * signal. The depth is thread-local because sessions on different threads share
 * this scheduler.
 */
internal object Scheduler {
    private val QUEUE = ArrayDeque<Effect>()
    private var flushing = false
    private val batchDepth = ThreadLocal.withInitial { 0 }

    @Synchronized
    fun schedule(effect: Effect) {
        if (!effect.scheduled) {
            effect.scheduled = true
            QUEUE.add(effect)
        }
        if (batchDepth.get() == 0) {
            flush()
        }
    }

    /**
     * Run [fn] and flush the queued effects once at the outermost boundary.
     * Effects never run inside the batch body, so every signal in the body is
     * observed at its final value.
     */
    @Synchronized
    fun batch(fn: Runnable) {
        val depth = batchDepth.get()
        batchDepth.set(depth + 1)
        try {
            fn.run()
        } finally {
            batchDepth.set(depth)
            if (depth == 0) {
                flush()
            }
        }
    }

    @Synchronized
    fun flush() {
        if (flushing) return
        flushing = true
        try {
            while (QUEUE.isNotEmpty()) {
                val effect = QUEUE.poll()
                effect.scheduled = false
                effect.runIfScheduled()
            }
        } finally {
            flushing = false
        }
    }

    /** Drop a destroyed effect from the queue. */
    @Synchronized
    fun cancel(effect: Effect) {
        QUEUE.remove(effect)
        effect.scheduled = false
    }
}
