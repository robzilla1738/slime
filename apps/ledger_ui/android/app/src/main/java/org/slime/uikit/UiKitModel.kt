package org.slime.uikit

import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import java.nio.charset.StandardCharsets

/**
 * Retained ViewModel backing FieldworkActivity with the exact same Slime core
 * as the WebAssembly and SwiftUI hosts. Preserves state, focus, selection, undo,
 * rich text, and replay journal across rotation and process death.
 */
class UiKitModel(private val savedState: SavedStateHandle) : ViewModel() {
    val size: Int = savedState.get<Int>("size") ?: 100_000
    var state: IntArray = savedState.get<IntArray>("ledger") ?: IntArray(UiKitNative.uiWords(size)).also {
        check(UiKitNative.uiInit(it, size)) { "ui_init failed" }
    }
        private set

    var replay: IntArray = savedState.get<IntArray>("replay") ?: IntArray(UiKitNative.replayWords(512)).also {
        val initHash = UiKitNative.fnvU32(state)
        check(UiKitNative.replayInit(it, 1, 512, initHash[0], initHash[1])) { "replay_init failed" }
    }
        private set

    val noteText: ByteArray = ByteArray(4096)
    val noteMeta: IntArray = IntArray(UiKitNative.rtMetaWords(4096, 64, 32)).also {
        check(UiKitNative.rtInit(noteText, it, 64, 32)) { "rt_init failed" }
    }

    val count: Int get() = UiKitNative.uiGet(state, 1, 0)
    val selectedId: Int get() = UiKitNative.uiGet(state, 2, 0)
    val canUndo: Boolean get() = UiKitNative.uiGet(state, 5, 0) != 0
    val canRedo: Boolean get() = UiKitNative.uiGet(state, 6, 0) != 0

    fun rowId(index: Int): Int = UiKitNative.uiGet(state, 3, index)
    fun quantity(id: Int): Int = UiKitNative.uiGet(state, 4, id)

    fun search(query: String, group: Int): Boolean {
        val trimmed = normalizeDigits(query.trim()).removePrefix("#")
        val id = when {
            trimmed.isEmpty() -> 0
            trimmed.all { it in '0'..'9' } -> trimmed.toIntOrNull()?.takeIf { it in 1..size } ?: (size + 1)
            else -> size + 1
        }
        val ok = UiKitNative.uiSend(state, 1, id, group)
        if (ok) record(2, 0, id, group)
        return ok
    }

    fun select(visibleIndex: Int): Boolean {
        val ok = UiKitNative.uiSend(state, 2, visibleIndex, 0)
        if (ok) record(3, 1, visibleIndex, 0)
        return ok
    }

    fun edit(raw: String): Int {
        val err = UiKitNative.validateInt(raw.toByteArray(StandardCharsets.UTF_8), 0, 9999, true)
        if (err != 0) return err
        val value = normalizeDigits(raw.trim()).toInt()
        if (UiKitNative.uiSend(state, 3, value, 0)) record(4, 1, value, 0)
        return 0
    }

    fun undo(): Boolean {
        val ok = UiKitNative.uiSend(state, 4, 0, 0)
        if (ok) record(5, 1, 0, 0)
        return ok
    }

    fun redo(): Boolean {
        val ok = UiKitNative.uiSend(state, 5, 0, 0)
        if (ok) record(6, 1, 0, 0)
        return ok
    }

    fun persist() {
        savedState["size"] = size
        savedState["ledger"] = state
        savedState["replay"] = replay
    }

    fun stateChecksumHex(): String {
        val h = UiKitNative.fnvU32(state)
        return "%08x%08x".format(h[1], h[0])
    }

    private fun record(kind: Int, target: Int, a: Int, b: Int) {
        val tick = UiKitNative.replayGet(replay, 2) * 8
        UiKitNative.replayPush(replay, tick, kind, target, a, b, 0, 0)
        persist()
    }

    private fun normalizeDigits(s: String): String = buildString(s.length) {
        for (ch in s) {
            when (ch) {
                in '\u0660'..'\u0669' -> append('0' + (ch - '\u0660'))
                in '\u06F0'..'\u06F9' -> append('0' + (ch - '\u06F0'))
                else -> append(ch)
            }
        }
    }
}
