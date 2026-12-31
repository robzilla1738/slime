package com.slime.mobilehost

import android.Manifest
import android.content.ComponentCallbacks2
import android.content.Context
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
 * Uses system widgets (`EditText` IME, `Button`, `SurfaceView`),
 * `SavedStateHandle` + `ViewModel` for rotation & process-death recovery,
 * TalkBack accessibility focus restoration, `WorkManager`, battery/thermal
 * throttling, and uncaught-exception `SLMRUN02` crash-to-replay export.
 */
class MainActivity : AppCompatActivity() {
    private lateinit var viewModel: MobileViewModel
    private lateinit var editor: EditText
    private lateinit var statusView: TextView
    private lateinit var computeView: ComputeSurfaceView
    private var suppressWatcher = false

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
        installCrashHandler(handle, File(storageDir, "crash_latest.slimerun"))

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
                if (next.startsWith(cur)) {
                    SlimeNative.docInsert(handle, next.substring(cur.length).toByteArray(Charsets.UTF_8))
                } else if (cur.startsWith(next) && cur.length - next.length == 1) {
                    SlimeNative.docBackspace(handle)
                } else if (next != cur) {
                    while (SlimeNative.docRead(handle).isNotEmpty()) {
                        SlimeNative.docBackspace(handle)
                    }
                    SlimeNative.docInsert(handle, next.toByteArray(Charsets.UTF_8))
                }
                refreshStatus(handle)
            }
        })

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
        val h = viewModel.handle
        if (h != 0L) {
            SlimeNative.setLifecycle(h, SlimeNative.LIFE_ACTIVE)
            SlimeNative.recoverWrite(h)
            syncBatteryPressure(h)
            refreshStatus(h)
        }
    }

    override fun onPause() {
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

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW && viewModel.handle != 0L) {
            SlimeNative.setLifecycle(viewModel.handle, SlimeNative.LIFE_LOW_MEMORY)
            SlimeNative.setBatteryPressure(viewModel.handle, 3)
            viewModel.persistSnapshot()
        }
    }

    private fun syncBatteryPressure(handle: Long) {
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        val level = if (pm.isPowerSaveMode) 1 else 0
        SlimeNative.setBatteryPressure(handle, level)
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
            4 -> editor
            5 -> findViewById(R.id.btn_save)
            6 -> findViewById(R.id.btn_undo)
            7 -> findViewById(R.id.btn_redo)
            8 -> computeView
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

    private fun installCrashHandler(handle: Long, crashFile: File) {
        val prev = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
            val reason = "jvm_${throwable.javaClass.simpleName}_${thread.name}"
            SlimeNative.exportCrashReplay(handle, reason, crashFile.absolutePath)
            prev?.uncaughtException(thread, throwable)
        }
    }
}
