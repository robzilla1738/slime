package org.slime.uikit

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.os.Bundle
import android.text.Editable
import android.text.TextWatcher
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.ViewModelProvider
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView

/**
 * Native Android host for Fieldwork backed by the exact same packages/ui_kit
 * Slime core via UiKitNative JNI. Uses RecyclerView for viewport-bounded
 * rendering of 100,000 / 1,000,000 rows, TalkBack semantics, RTL mirroring,
 * IME-safe text entry, and a custom Canvas bar chart beside native widgets.
 */
class FieldworkActivity : AppCompatActivity() {
    private lateinit var model: UiKitModel
    private lateinit var adapter: LedgerAdapter
    private lateinit var qtyInput: EditText
    private lateinit var errorText: TextView
    private lateinit var statusText: TextView
    private lateinit var chartView: NearbyChartView
    private lateinit var undoBtn: Button
    private lateinit var redoBtn: Button

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        model = ViewModelProvider(this)[UiKitModel::class.java]

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            val pad = (16 * resources.displayMetrics.density).toInt()
            setPadding(pad, pad, pad, pad)
        }
        ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.ime())
            v.setPadding(bars.left + 16, bars.top + 16, bars.right + 16, bars.bottom + 16)
            insets
        }

        val searchInput = EditText(this).apply {
            hint = getString(R.string.search_hint)
            contentDescription = getString(R.string.search_hint)
            minHeight = dp(48)
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, st: Int, c: Int, a: Int) {}
                override fun onTextChanged(s: CharSequence?, st: Int, b: Int, c: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    model.search(s?.toString() ?: "", 0)
                    adapter.notifyDataSetChanged()
                }
            })
        }

        val listView = RecyclerView(this).apply {
            layoutManager = LinearLayoutManager(this@FieldworkActivity)
            contentDescription = getString(R.string.inventory)
            adapter = LedgerAdapter(model) { index ->
                if (model.select(index)) syncDetail()
            }.also { this@FieldworkActivity.adapter = it }
        }

        qtyInput = EditText(this).apply {
            hint = getString(R.string.on_hand)
            contentDescription = getString(R.string.on_hand)
            minHeight = dp(48)
            setOnKeyListener { _, keyCode, ev ->
                if (ev.action == KeyEvent.ACTION_DOWN && keyCode == KeyEvent.KEYCODE_ENTER) {
                    saveEdit()
                    true
                } else false
            }
        }

        errorText = TextView(this).apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_ASSERTIVE
        }
        statusText = TextView(this).apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }

        val saveBtn = Button(this).apply {
            text = getString(R.string.save)
            minHeight = dp(48)
            setOnClickListener { saveEdit() }
        }
        undoBtn = Button(this).apply {
            text = getString(R.string.undo)
            minHeight = dp(48)
            setOnClickListener { if (model.undo()) syncDetail() }
        }
        redoBtn = Button(this).apply {
            text = getString(R.string.redo)
            minHeight = dp(48)
            setOnClickListener { if (model.redo()) syncDetail() }
        }
        chartView = NearbyChartView(this, model).apply {
            contentDescription = getString(R.string.chart_description)
        }

        val rowBtns = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            addView(saveBtn)
            addView(undoBtn)
            addView(redoBtn)
        }
        root.addView(searchInput)
        root.addView(listView, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
        root.addView(qtyInput)
        root.addView(rowBtns)
        root.addView(errorText)
        root.addView(statusText)
        root.addView(chartView, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(120)))

        setContentView(root)
        syncDetail()
    }

    private fun saveEdit() {
        val err = model.edit(qtyInput.text?.toString() ?: "")
        if (err != 0) {
            errorText.text = getString(R.string.invalid_quantity)
            qtyInput.error = errorText.text
            qtyInput.requestFocus()
            errorText.sendAccessibilityEvent(AccessibilityEvent.TYPE_ANNOUNCEMENT)
            return
        }
        errorText.text = ""
        qtyInput.error = null
        syncDetail()
        statusText.text = "${getString(R.string.save)} #${model.selectedId}"
    }

    private fun syncDetail() {
        qtyInput.setText(model.quantity(model.selectedId).toString())
        undoBtn.isEnabled = model.canUndo
        redoBtn.isEnabled = model.canRedo
        adapter.notifyDataSetChanged()
        chartView.invalidate()
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()
}

private class LedgerAdapter(
    private val model: UiKitModel,
    private val onSelect: (Int) -> Unit
) : RecyclerView.Adapter<LedgerViewHolder>() {
    override fun getItemCount(): Int = model.count
    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): LedgerViewHolder {
        val tv = TextView(parent.context).apply {
            minHeight = (48 * parent.resources.displayMetrics.density).toInt()
            val pad = (12 * parent.resources.displayMetrics.density).toInt()
            setPadding(pad, pad, pad, pad)
            isFocusable = true
        }
        return LedgerViewHolder(tv)
    }

    override fun onBindViewHolder(holder: LedgerViewHolder, position: Int) {
        val id = model.rowId(position)
        val qty = model.quantity(id)
        val selected = id == model.selectedId
        holder.textView.text = "#${id.toString().padStart(6, '0')} · $qty"
        holder.textView.isSelected = selected
        holder.textView.accessibilityDelegate = object : View.AccessibilityDelegate() {
            override fun onInitializeAccessibilityNodeInfo(host: View, info: AccessibilityNodeInfo) {
                super.onInitializeAccessibilityNodeInfo(host, info)
                info.isSelected = selected
                info.collectionItemInfo = AccessibilityNodeInfo.CollectionItemInfo.obtain(position, 1, 0, 1, false, selected)
            }
        }
        holder.textView.setOnClickListener { onSelect(position) }
    }
}

private class LedgerViewHolder(val textView: TextView) : RecyclerView.ViewHolder(textView)

private class NearbyChartView(context: Context, private val model: UiKitModel) : View(context) {
    private val barPaint = Paint(Paint.ANTI_ALIAS_FLAG)

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val start = maxOf(1, minOf(model.size - 5, model.selectedId - 2))
        val values = FloatArray(6) { i -> model.quantity(start + i).toFloat() }
        val active = model.selectedId - start
        val rtl = layoutDirection == LAYOUT_DIRECTION_RTL
        val rects = UiKitNative.chartBars(values, width.toFloat(), height.toFloat(), 8f, rtl, active)
        for (i in 0 until 6) {
            val base = i * 6
            val x = rects[base]
            val y = rects[base + 1]
            val w = rects[base + 2]
            val h = rects[base + 3]
            val isActive = rects[base + 5] > 0.5f
            barPaint.color = if (isActive) 0xFF07684D.toInt() else 0xFFCFD8D3.toInt()
            canvas.drawRect(x, y, x + w, y + h, barPaint)
        }
    }
}
