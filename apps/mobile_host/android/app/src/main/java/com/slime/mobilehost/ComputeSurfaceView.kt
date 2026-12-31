package com.slime.mobilehost

import android.content.Context
import android.util.AttributeSet
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView

/**
 * Interactive touch compute & mini-game surface.
 * Signals GPU device loss (`onDeviceLoss`) when the underlying surface/EGL
 * context is torn down and resumes deterministically on the CPU fallback path.
 */
class ComputeSurfaceView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null
) : SurfaceView(context, attrs), SurfaceHolder.Callback {
    private var nativeHandle: Long = 0L

    init {
        holder.addCallback(this)
        isFocusable = true
        contentDescription = context.getString(R.string.compute_surface_desc)
    }

    fun bind(handle: Long) {
        nativeHandle = handle
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        if (nativeHandle != 0L) {
            SlimeNative.resumeJobFallback(nativeHandle)
        }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        if (nativeHandle != 0L) {
            val orient = if (width > height) 1 else 0
            SlimeNative.onRotation(nativeHandle, width.toFloat(), height.toFloat(), orient)
        }
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        if (nativeHandle != 0L) {
            SlimeNative.onDeviceLoss(nativeHandle)
        }
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (nativeHandle != 0L && width > 0) {
            val norm = (event.x / width.toFloat()).coerceIn(0f, 1f)
            SlimeNative.gameStep(nativeHandle, norm, 16)
            return true
        }
        return super.onTouchEvent(event)
    }
}
