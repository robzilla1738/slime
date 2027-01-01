/* Best-effort OS real-time audio thread promotion (G11 / X07).
 * Uses Mach THREAD_TIME_CONSTRAINT_POLICY on macOS (falling back to
 * QOS_CLASS_USER_INTERACTIVE), SCHED_FIFO on Linux, and MMCSS "Pro Audio"
 * (via dynamic avrt.dll lookup) on Windows, falling back honestly to
 * "default" when the OS denies elevated scheduling privilege.
 */
#pragma once

#include <stdint.h>
#include <pthread.h>

#if defined(__APPLE__)
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/thread_policy.h>
#include <pthread/qos.h>
#elif defined(__linux__)
#include <sched.h>
#elif defined(_WIN32)
#include <windows.h>
#endif

static inline const char *slime_promote_audio_rt_thread(uint32_t frames, double sample_rate) {
    if (frames == 0u || sample_rate <= 0.0) return "default";
#if defined(__APPLE__)
    mach_timebase_info_data_t tb = { 0u, 0u };
    if (mach_timebase_info(&tb) == KERN_SUCCESS && tb.numer > 0u) {
        double period_ns = ((double)frames * 1.0e9) / sample_rate;
        double ns_to_abs = (double)tb.denom / (double)tb.numer;
        uint32_t period = (uint32_t)(period_ns * ns_to_abs);
        if (period < 4u) period = 4u;
        uint32_t computation = period / 4u;
        if (computation < 1u) computation = 1u;
        uint32_t constraint = (uint32_t)(period_ns * 0.9 * ns_to_abs);
        if (constraint < computation) constraint = computation;
        thread_time_constraint_policy_data_t pol = {
            .period = period,
            .computation = computation,
            .constraint = constraint,
            .preemptible = 1,
        };
        if (thread_policy_set(mach_thread_self(), THREAD_TIME_CONSTRAINT_POLICY,
                              (thread_policy_t)&pol,
                              THREAD_TIME_CONSTRAINT_POLICY_COUNT) == KERN_SUCCESS) {
            return "mach_time_constraint";
        }
    }
    if (pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) == 0) {
        return "qos_user_interactive";
    }
    return "default";
#elif defined(__linux__)
    int pmin = sched_get_priority_min(SCHED_FIFO);
    int pmax = sched_get_priority_max(SCHED_FIFO);
    if (pmin >= 0 && pmax >= pmin) {
        struct sched_param sp = { .sched_priority = (pmax > pmin) ? (pmax - 1) : pmax };
        if (pthread_setschedparam(pthread_self(), SCHED_FIFO, &sp) == 0) {
            return "sched_fifo";
        }
    }
    return "default";
#elif defined(_WIN32)
    typedef HANDLE(WINAPI *av_set_fn)(LPCWSTR, LPDWORD);
    HMODULE avrt = LoadLibraryA("avrt.dll");
    if (avrt) {
        av_set_fn fn = (av_set_fn)(uintptr_t)GetProcAddress(avrt, "AvSetMmThreadCharacteristicsW");
        DWORD task_idx = 0;
        if (fn && fn(L"Pro Audio", &task_idx) != NULL) {
            return "mmcss_pro_audio";
        }
        FreeLibrary(avrt);
    }
    return "default";
#else
    (void)frames;
    (void)sample_rate;
    return "default";
#endif
}
