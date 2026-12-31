package com.slime.mobilehost

import android.content.Context
import androidx.work.Worker
import androidx.work.WorkerParameters
import java.io.File

/**
 * Battery-aware background work adapter backed by AndroidX WorkManager.
 */
class SyncWorker(
    context: Context,
    params: WorkerParameters
) : Worker(context, params) {
    override fun doWork(): Result {
        val dir = File(applicationContext.filesDir, "slime_mobile")
        val handle = SlimeNative.create(dir.absolutePath)
        if (handle == 0L) return Result.retry()
        return try {
            SlimeNative.reopenOffline(handle)
            SlimeNative.recoverWrite(handle)
            Result.success()
        } finally {
            SlimeNative.destroy(handle)
        }
    }
}
