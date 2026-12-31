package com.slime.mobilehost

import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * Pure JVM contract test matching shared `packages/mobile_core` constants.
 * Native JNI round-trip requires Android NDK + emulator/device.
 */
class MobileCoreContractTest {
    @Test
    fun capabilityIdsMatchSharedCore() {
        assertEquals(0, SlimeNative.CAP_FILES)
        assertEquals(1, SlimeNative.CAP_KEYBOARD)
        assertEquals(2, SlimeNative.CAP_CAMERA)
        assertEquals(3, SlimeNative.CAP_LOCATION)
        assertEquals(4, SlimeNative.CAP_NOTIFICATIONS)
        assertEquals(5, SlimeNative.CAP_BACKGROUND_WORK)
    }

    @Test
    fun lifecycleConstantsMatchSharedCore() {
        assertEquals(0, SlimeNative.LIFE_ACTIVE)
        assertEquals(1, SlimeNative.LIFE_INACTIVE)
        assertEquals(2, SlimeNative.LIFE_BACKGROUND)
        assertEquals(4, SlimeNative.LIFE_LOW_MEMORY)
    }
}
