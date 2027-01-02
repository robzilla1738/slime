/* Shared constants, error codes, and optional in-process zero-RPC C ABI for
 * Slime's direct native GPU runtimes (Metal, Vulkan, D3D12). */
#ifndef SLIME_GPU_RT_H
#define SLIME_GPU_RT_H
#include <stddef.h>
#include <stdint.h>

#define SLIME_GPU_MAX_QUEUES 4
#define SLIME_GPU_MAX_BUFFERS 1024
#define SLIME_GPU_MAX_TEXTURES 64
#define SLIME_GPU_MAX_PIPELINES 256
#define SLIME_GPU_MAX_FENCES 4096

#define SLIME_GPU_USAGE_STORAGE    (1u << 0)
#define SLIME_GPU_USAGE_UNIFORM    (1u << 1)
#define SLIME_GPU_USAGE_INDIRECT   (1u << 2)
#define SLIME_GPU_USAGE_MAP_READ   (1u << 3)
#define SLIME_GPU_USAGE_HOST_WRITE (1u << 4)

#define SLIME_GPU_ERR_UNSUPPORTED  "E_GPU_UNSUPPORTED"
#define SLIME_GPU_ERR_OOM          "E_GPU_OOM"
#define SLIME_GPU_ERR_STALE_HANDLE "E_GPU_STALE_HANDLE"
#define SLIME_GPU_ERR_IN_FLIGHT    "E_GPU_IN_FLIGHT"
#define SLIME_GPU_ERR_DEVICE_LOST  "E_GPU_DEVICE_LOST"
#define SLIME_GPU_ERR_QUEUE_FAULT  "E_GPU_QUEUE_FAULT"
#define SLIME_GPU_ERR_SHADER       "E_GPU_SHADER_INVALID"

#if defined(_WIN32)
#define SLIME_GPU_EXPORT __declspec(dllexport)
#else
#define SLIME_GPU_EXPORT __attribute__((visibility("default")))
#endif

typedef struct {
    uint32_t indirect, async_mode, qidx, pipe_id, nbufs, ntexs, nwaits, _pad;
    uint64_t g0, g1, g2;
    const uint32_t *buf_ids, *tex_ids;
    const uint64_t *buf_offs, *wait_fences;
} SlimeGpuInprocDispatch;

#ifdef SLIME_GPU_LIB
SLIME_GPU_EXPORT int slime_gpu_inproc_init(char *probe, size_t pcap, char *err, size_t ecap);
SLIME_GPU_EXPORT void slime_gpu_inproc_shutdown(void);
SLIME_GPU_EXPORT int slime_gpu_inproc_math_mode(const char *mode, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_fault(const char *mode, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_recover(uint64_t *epoch, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_alloc(uint32_t id, uint64_t bytes, uint32_t usage, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_free(uint32_t id, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_write(uint32_t id, uint64_t off, const uint8_t *src, uint64_t len, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_read(uint32_t id, uint64_t off, uint8_t *dst, uint64_t len, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_compile(uint32_t pid, uint32_t tx, uint32_t ty, uint32_t tz, const char *entry, const uint8_t *src, uint32_t src_len, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_dispatch(const SlimeGpuInprocDispatch *d, uint64_t *fence, uint64_t *gpu_ns, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_copy(uint32_t qidx, int async_mode, uint32_t dst_id, uint64_t dst_off, uint32_t src_id, uint64_t src_off, uint64_t len, const uint64_t *waits, uint32_t nwaits, uint64_t *fence, uint64_t *gpu_ns, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_poll(uint64_t fence, int *done, uint64_t *gpu_ns, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_wait(uint64_t fence, uint64_t *gpu_ns, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_create_tex(uint32_t id, uint32_t w, uint32_t h, const char *fmt, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_read_tex(uint32_t id, uint8_t *dst, uint64_t cap, uint64_t *out_len, char *err, size_t ecap);
SLIME_GPU_EXPORT int slime_gpu_inproc_render_quad(uint32_t w, uint32_t h, const char *vs_entry, const char *fs_entry, const uint8_t *src, uint32_t src_len, uint8_t *dst, uint64_t cap, uint64_t *out_len, char *err, size_t ecap);
#endif
#endif /* SLIME_GPU_RT_H */
