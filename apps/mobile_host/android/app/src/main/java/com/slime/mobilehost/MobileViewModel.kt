package com.slime.mobilehost

import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import java.io.File
import java.nio.ByteBuffer

/**
 * Survives configuration changes (rotation) and restores exact `SLMMOB01`
 * logical state + accessible focus ID after process death via SavedStateHandle.
 */
class MobileViewModel(private val savedState: SavedStateHandle) : ViewModel() {
    var handle: Long = 0L
        private set

    fun ensureInitialized(storageDir: File): Long {
        if (handle != 0L) return handle
        storageDir.mkdirs()
        handle = SlimeNative.create(storageDir.absolutePath)
        val savedSnap = savedState.get<ByteArray>(KEY_SNAPSHOT)
        if (savedSnap != null && savedSnap.isNotEmpty()) {
            val direct = ByteBuffer.allocateDirect(savedSnap.size)
            direct.put(savedSnap)
            direct.flip()
            SlimeNative.snapshotDecodeDirect(handle, direct, savedSnap.size)
        } else {
            SlimeNative.reopenOffline(handle)
        }
        SlimeNative.recoverWrite(handle)
        return handle
    }

    fun persistSnapshot() {
        if (handle == 0L) return
        val bytes = SlimeNative.snapshotEncode(handle)
        if (bytes.isNotEmpty()) {
            savedState[KEY_SNAPSHOT] = bytes
        }
    }

    override fun onCleared() {
        persistSnapshot()
        if (handle != 0L) {
            SlimeNative.destroy(handle)
            handle = 0L
        }
        super.onCleared()
    }

    companion object {
        private const val KEY_SNAPSHOT = "slmmob01_snapshot"
    }
}
