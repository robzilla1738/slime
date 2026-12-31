package com.slime.mobilehost

import android.Manifest
import android.content.BroadcastReceiver
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.os.Bundle
import android.os.PowerManager
import android.text.Editable
import android.text.TextWatcher
import android.view.View
import android.view.accessibility.AccessibilityEvent
import android.widget.Button
import android.widget.EditText
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.lifecycle.ViewModelProvider
import androidx.work.Constraints
import androidx.work.ExistingWorkPolicy
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import java.io.File

/**
 * Native Android host over the shared Slime core (`libmobile_core.a`).
 * Registers a live `ACTION_POWER_SAVE_MODE_CHANGED` receiver, maps all 11
 * focus IDs to real distinct views, uses UTF-8 scalar-safe diffing (checking
 * error returns), and guards the crash handler with `AtomicLong` to prevent UAF.
 */
class MainActivity : AppCompatActivity() {
    private lateinit var viewModel: MobileViewModel
    private lateinit var editor: EditText
    private lateinit var statusView: TextView
    private lateinit var computeView: ComputeSurfaceView
    private var suppressWatcher = false
    private var powerReceiverRegistered = false
    private var prevUncaught: Thread.UncaughtExceptionHandler? = null

    private val powerSaveReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            val h = viewModel.handle
            if (h != 0L) syncBatteryPressure(h)
        }
    }

    private val requestPerm = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { results ->
        val h = viewModel.handle
        if (h == 0L) return@registerForActivityResult
        results[Manifest.permission.CAMERA]?.let { ok ->
            SlimeNative.capSet(h, SlimeNative.CAP_CAMERA, if (ok) SlimeNative.CAP_GRANTED else SlimeNative.CAP_DENIED)
        }
        results[Manifest.permission.ACCESS_FINE_LOCATION]?.let { ok ->
            SlimeNative.capSet(h, SlimeNative.CAP_LOCATION, if (ok) SlimeNative.CAP_GRANTED else SlimeNative.CAP_DENIED)
        }
        results[Manifest.permission.POST_NOTIFICATIONS]?.let { ok ->
            SlimeNative.capSet(h, SlimeNative.CAP_NOTIFICATIONS, if (ok) SlimeNative.CAP_GRANTED else SlimeNative.CAP_DENIED)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)

        viewModel = ViewModelProvider(this)[MobileViewModel::class.java]
        val storageDir = File(filesDir, "slime_mobile")
        val handle = viewModel.ensureInitialized(storageDir)
        installCrashHandler(File(storageDir, "crash_latest.slimerun"))

        editor = findViewById(R.id.note_editor)
        statusView = findViewById(R.id.status_text)
        computeView = findViewById(R.id.compute_surface)
        computeView.bind(handle)

        editor.setText(String(SlimeNative.docRead(handle), Charsets.UTF_8))
        editor.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
            override fun afterTextChanged(s: Editable?) {
                if (suppressWatcher) return
                val next = s?.toString() ?: ""
                val cur = String(SlimeNative.docRead(handle), Charsets.UTF_8)
                val rc = applyUtf8Diff(handle, cur, next)
                if (rc != 0) {
                    statusView.text = "Edit rejected (code $rc)"
                } else {
                    refreshStatus(handle)
                }
            }
        })

        findViewById<Button>(R.id.tab_notes).setOnClickListener { SlimeNative.focusSet(handle, 1); SlimeNative.setTab(handle, 0) }
        findViewById<Button>(R.id.tab_compute).setOnClickListener { SlimeNative.focusSet(handle, 2); SlimeNative.setTab(handle, 1) }
        findViewById<Button>(R.id.tab_game).setOnClickListener { SlimeNative.focusSet(handle, 3); SlimeNative.setTab(handle, 2) }
        findViewById<Button>(R.id.btn_save).setOnClickListener {
            SlimeNative.focusSet(handle, 5)
            val rc = SlimeNative.saveAtomic(handle, 0)
            viewModel.persistSnapshot()
            statusView.text = if (rc == 0) getString(R.string.status_saved) else "Save error $rc"
        }
        findViewById<Button>(R.id.btn_undo).setOnClickListener {
            SlimeNative.focusSet(handle, 6)
            SlimeNative.docUndo(handle)
            syncEditor(handle)
        }
        findViewById<Button>(R.id.btn_redo).setOnClickListener {
            SlimeNative.focusSet(handle, 7)
            SlimeNative.docRedo(handle)
            syncEditor(handle)
        }
        findViewById<Button>(R.id.btn_run_job).setOnClickListener {
            SlimeNative.focusSet(handle, 9)
            val rc = SlimeNative.jobStart(handle, 2, 2, 10, 10, 1)
            if (rc == 0) {
                val sample = intArrayOf(11, 11, 10, 1, 0, 7, 9, 10, 1, 0)
                SlimeNative.jobStep(handle, sample)
            }
            val sum = SlimeNative.jobSummary(handle)
            statusView.text = "Best #${sum[4]} (${sum[2]}/${sum[3]})"
        }
        findViewById<Button>(R.id.btn_cancel_job).setOnClickListener {
            SlimeNative.focusSet(handle, 10)
            SlimeNative.jobCancel(handle)
            statusView.text = "Job cancelled"
        }
        findViewById<Button>(R.id.btn_caps).setOnClickListener {
            SlimeNative.focusSet(handle, 11)
            requestDeclaredCapabilities()
            scheduleCheckpointWork()
        }

        val dm = resources.displayMetrics
        val orient = if (resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE) 1 else 0
        SlimeNative.onRotation(handle, dm.widthPixels / dm.density, dm.heightPixels / dm.density, orient)
        restoreAccessibleFocus(SlimeNative.focusGet(handle))
        refreshStatus(handle)
    }

    override fun onResume() {
        super.onResume()
        if (!powerReceiverRegistered) {
            registerReceiver(powerSaveReceiver, IntentFilter(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED))
            powerReceiverRegistered = true
        }
        val h = viewModel.handle
        if (h != 0L) {
            SlimeNative.setLifecycle(h, SlimeNative.LIFE_ACTIVE)
            SlimeNative.recoverWrite(h)
            syncBatteryPressure(h)
            refreshStatus(h)
        }
    }

    override fun onPause() {
        if (powerReceiverRegistered) {
            unregisterReceiver(powerSaveReceiver)
            powerReceiverRegistered = false
        }
        val h = viewModel.handle
        if (h != 0L) {
            SlimeNative.setLifecycle(h, SlimeNative.LIFE_INACTIVE)
            viewModel.persistSnapshot()
        }
        super.onPause()
    }

    override fun onStop() {
        val h = viewModel.handle
        if (h != 0L) {
            SlimeNative.setLifecycle(h, SlimeNative.LIFE_BACKGROUND)
            if (SlimeNative.docDirty(h)) {
                SlimeNative.saveAtomic(h, 0)
            }
            viewModel.persistSnapshot()
        }
        super.onStop()
    }

    override fun onDestroy() {
        if (prevUncaught != null) {
            Thread.setDefaultUncaughtExceptionHandler(prevUncaught)
            prevUncaught = null
        }
        super.onDestroy()
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW && viewModel.handle != 0L) {
            SlimeNative.setLifecycle(viewModel.handle, SlimeNative.LIFE_LOW_MEMORY)
            SlimeNative.setBatteryPressure(viewModel.handle, 3)
            viewModel.persistSnapshot()
        }
    }

    private fun applyUtf8Diff(handle: Long, cur: String, next: String): Int {
        if (cur == next) return 0
        val oldB = cur.toByteArray(Charsets.UTF_8)
        val newB = next.toByteArray(Charsets.UTF_8)
        var prefix = 0
        while (prefix < oldB.size && prefix < newB.size && oldB[prefix] == newB[prefix]) prefix++
        while (prefix > 0 && (oldB[prefix].toInt() and 0xc0) == 0x80) prefix--
        var suffix = 0
        while (suffix < oldB.size - prefix && suffix < newB.size - prefix &&
            oldB[oldB.size - 1 - suffix] == newB[newB.size - 1 - suffix]) suffix++
        while (suffix > 0 && (newB[newB.size - suffix].toInt() and 0xc0) == 0x80) suffix--

        val oldEnd = oldB.size - suffix
        SlimeNative.docSetCursor(handle, oldEnd)
        var pos = oldEnd
        while (pos > prefix) {
            val brc = SlimeNative.docBackspace(handle)
            if (brc != 0) return brc
            pos--
            while (pos > prefix && (oldB[pos].toInt() and 0xc0) == 0x80) pos--
        }
        val ins = newB.copyOfRange(prefix, newB.size - suffix)
        return if (ins.isEmpty()) 0 else SlimeNative.docInsert(handle, ins)
    }

    private fun syncBatteryPressure(handle: Long) {
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        SlimeNative.setBatteryPressure(handle, if (pm.isPowerSaveMode) 1 else 0)
    }

    private fun syncEditor(handle: Long) {
        suppressWatcher = true
        editor.setText(String(SlimeNative.docRead(handle), Charsets.UTF_8))
        editor.setSelection(editor.text.length)
        suppressWatcher = false
        refreshStatus(handle)
    }

    private fun refreshStatus(handle: Long) {
        statusView.text = if (SlimeNative.docDirty(handle)) {
            getString(R.string.status_unsaved)
        } else {
            getString(R.string.status_saved)
        }
    }

    private fun restoreAccessibleFocus(focusId: Int) {
        val target: View? = when (focusId) {
            1 -> findViewById(R.id.tab_notes)
            2 -> findViewById(R.id.tab_compute)
            3 -> findViewById(R.id.tab_game)
            4 -> editor
            5 -> findViewById(R.id.btn_save)
            6 -> findViewById(R.id.btn_undo)
            7 -> findViewById(R.id.btn_redo)
            8 -> computeView
            9 -> findViewById(R.id.btn_run_job)
            10 -> findViewById(R.id.btn_cancel_job)
            11 -> findViewById(R.id.btn_caps)
            else -> editor
        }
        target?.post {
            target.requestFocus()
            target.sendAccessibilityEvent(AccessibilityEvent.TYPE_VIEW_FOCUSED)
        }
    }

    private fun requestDeclaredCapabilities() {
        val needed = listOf(
            Manifest.permission.CAMERA,
            Manifest.permission.ACCESS_FINE_LOCATION,
            Manifest.permission.POST_NOTIFICATIONS
        ).filter {
            ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED
        }
        if (needed.isNotEmpty()) {
            requestPerm.launch(needed.toTypedArray())
        }
    }

    private fun scheduleCheckpointWork() {
        val constraints = Constraints.Builder()
            .setRequiresBatteryNotLow(true)
            .build()
        val req = OneTimeWorkRequestBuilder<SyncWorker>()
            .setConstraints(constraints)
            .build()
        WorkManager.getInstance(this)
            .enqueueUniqueWork("slime_checkpoint", ExistingWorkPolicy.KEEP, req)
    }

    private fun installCrashHandler(crashFile: File) {
        val prev = Thread.getDefaultUncaughtExceptionHandler()
        prevUncaught = prev
        Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
            val h = viewModel.activeHandle.get()
            if (h != 0L) {
                val reason = "jvm_${throwable.javaClass.simpleName}_${thread.name}"
                SlimeNative.exportCrashReplay(h, reason, crashFile.absolutePath)
            }
            prev?.uncaughtException(thread, throwable)
        }
    }
}
