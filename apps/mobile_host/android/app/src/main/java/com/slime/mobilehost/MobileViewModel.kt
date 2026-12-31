package com.slime.mobilehost

import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import java.io.File
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicLong

/**
 * Survives configuration changes (rotation) and restores exact `SLMMOB01` v2
 * logical state + accessible focus ID after process death via SavedStateHandle.
 * Clears `activeHandle` atomically before `destroy()` so crash handlers never UAF.
 */
class MobileViewModel(private val savedState: SavedStateHandle) : ViewModel() {
    val activeHandle = AtomicLong(0L)
    var handle: Long
        get() = activeHandle.get()
        private set(value) { activeHandle.set(value) }

    fun ensureInitialized(storageDir: File): Long {
        val cur = activeHandle.get()
        if (cur != 0L) return cur
        storageDir.mkdirs()
        val created = SlimeNative.create(storageDir.absolutePath)
        activeHandle.set(created)
        val savedSnap = savedState.get<ByteArray>(KEY_SNAPSHOT)
        if (savedSnap != null && savedSnap.isNotEmpty()) {
            val direct = ByteBuffer.allocateDirect(savedSnap.size)
            direct.put(savedSnap)
            direct.flip()
            SlimeNative.snapshotDecodeDirect(created, direct, savedSnap.size)
        } else {
            // Preserve saved online/offline flag instead of forcing offline mode.
            SlimeNative.restoreSnapshot(created)
        }
        SlimeNative.recoverWrite(created)
        return created
    }

    fun persistSnapshot() {
        val h = activeHandle.get()
        if (h == 0L) return
        val bytes = SlimeNative.snapshotEncode(h)
        if (bytes.isNotEmpty()) {
            savedState[KEY_SNAPSHOT] = bytes
        }
    }

    override fun onCleared() {
        persistSnapshot()
        val h = activeHandle.getAndSet(0L)
        if (h != 0L) {
            SlimeNative.destroy(h)
        }
        super.onCleared()
    }

    companion object {
        private const val KEY_SNAPSHOT = "slmmob01_snapshot"
    }
}
