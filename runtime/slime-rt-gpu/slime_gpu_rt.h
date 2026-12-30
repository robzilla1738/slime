/*
 * Shared protocol constants and error codes for Slime's direct native GPU runtimes
 * (`slime_gpu_metal.m`, `slime_gpu_vulkan.c`, `slime_gpu_d3d12.c`).
 *
 * Protocol (line-oriented control on stdin/stdout with exact length-prefixed binary payloads):
 *   PROBE
 *   ALLOC <id> <bytes> <usage_bits>
 *   FREE <id>
 *   WRITE <id> <offset> <len>           (+ <len> raw bytes)
 *   READ <id> <offset> <len>            (-> OK <len>\n + <len> raw bytes)
 *   CREATE_TEX <id> <w> <h> <format>
 *   READ_TEX <id>                       (-> OK <len>\n + <len> raw bytes)
 *   COMPILE <pipe_id> <tx> <ty> <tz> <entry_len> <src_len> (+ entry + shader bytes)
 *   DISPATCH <mode:0|1> <async:0|1> <queue> <pipe_id> <gx|args_id> <gy|args_off> <gz> <nbufs> <ntexs> <nwaits> [buf:off ...] [tex ...] [wait_fence ...]
 *   POLL <fence>
 *   WAIT <fence>
 *   FAULT <queue_fault|device_lost|clear>
 *   RECOVER
 *   RENDER_QUAD <w> <h> <vs_len> <fs_len> <src_len> (+ vs + fs + shader bytes)
 *   QUIT
 */

#ifndef SLIME_GPU_RT_H
#define SLIME_GPU_RT_H

#include <stdint.h>

#define SLIME_GPU_MAX_QUEUES 4
#define SLIME_GPU_MAX_BUFFERS 1024
#define SLIME_GPU_MAX_TEXTURES 64
#define SLIME_GPU_MAX_PIPELINES 256
#define SLIME_GPU_MAX_FENCES 4096

#define SLIME_GPU_USAGE_STORAGE   (1u << 0)
#define SLIME_GPU_USAGE_UNIFORM   (1u << 1)
#define SLIME_GPU_USAGE_INDIRECT  (1u << 2)
#define SLIME_GPU_USAGE_MAP_READ  (1u << 3)
#define SLIME_GPU_USAGE_HOST_WRITE (1u << 4)

#define SLIME_GPU_ERR_UNSUPPORTED   "E_GPU_UNSUPPORTED"
#define SLIME_GPU_ERR_OOM           "E_GPU_OOM"
#define SLIME_GPU_ERR_STALE_HANDLE  "E_GPU_STALE_HANDLE"
#define SLIME_GPU_ERR_IN_FLIGHT     "E_GPU_IN_FLIGHT"
#define SLIME_GPU_ERR_DEVICE_LOST   "E_GPU_DEVICE_LOST"
#define SLIME_GPU_ERR_QUEUE_FAULT   "E_GPU_QUEUE_FAULT"
#define SLIME_GPU_ERR_SHADER        "E_GPU_SHADER_INVALID"

#endif /* SLIME_GPU_RT_H */
