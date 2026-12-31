#ifndef SLIME_MOBILE_BRIDGE_H
#define SLIME_MOBILE_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/*
 * Portable C11 mobile host boundary shared by the iOS SwiftUI/UIKit host and
 * the Android Kotlin/JNI host.
 *
 * Error contract:
 * - Functions returning `uint32_t` return Slime core status codes (`0` = OK,
 *   `1` = ERR_FULL, `2` = ERR_BOUNDS, `3` = ERR_INVALID_UTF8, `4` = ERR_NO_UNDO,
 *   `5` = ERR_NO_REDO, `6` = ERR_BAD_SNAPSHOT, `7` = ERR_CHECKSUM,
 *   `8` = ERR_CAP_DENIED, `9` = ERR_WRITE_CONFLICT, `10` = ERR_JOB_NOT_RUNNING).
 * - Functions returning `int` return `0` on success or negative POSIX errno
 *   (`-EINVAL`, `-EACCES`, `-ENOENT`, `-EIO`, `-EFBIG`, `-EBADMSG`,
 *   `-ECANCELED`, `-ENAMETOOLONG`, `-EBUSY`, `-ENOSYS`).
 */

#define MOBILE_RING_CAP 64u
#define MOBILE_DOC_CAP 1024u
#define MOBILE_SNAP_MAX 12288u
#define MOBILE_PATH_MAX 512u

/* Atomic write fault-injection stages (0 = normal). */
#define MOBILE_FAULT_NONE 0
#define MOBILE_FAULT_MID_TEMP 1    /* truncate temp file before flush */
#define MOBILE_FAULT_PRE_RENAME 2  /* temp flushed completely, halt before rename */
#define MOBILE_FAULT_POST_RENAME 3 /* rename done, halt before commit notification */

/* SLMRUN02 event kinds matching crates/slime-replay/src/slimerun.rs. */
#define MOBILE_EV_CAP_CALL 1u
#define MOBILE_EV_CANCEL 3u
#define MOBILE_EV_REQUEST_START 4u
#define MOBILE_EV_TX_COMMIT_INTENT 6u
#define MOBILE_EV_TX_OUTCOME 7u
#define MOBILE_EV_RESPONSE_SENT 8u
#define MOBILE_EV_RECORD_GAP 10u
#define MOBILE_EV_HANDLE_OPEN 11u
#define MOBILE_EV_HANDLE_CLOSE 12u

/* Host capability IDs matching packages/mobile_core. */
#define MOBILE_CAP_FILES 0u
#define MOBILE_CAP_KEYBOARD 1u
#define MOBILE_CAP_CAMERA 2u
#define MOBILE_CAP_LOCATION 3u
#define MOBILE_CAP_NOTIFICATIONS 4u
#define MOBILE_CAP_BACKGROUND_WORK 5u

/* Host capability states matching packages/mobile_core. */
#define MOBILE_CAP_UNKNOWN 0u
#define MOBILE_CAP_PROMPTED 1u
#define MOBILE_CAP_GRANTED 2u
#define MOBILE_CAP_DENIED 3u
#define MOBILE_CAP_RESTRICTED 4u
#define MOBILE_CAP_UNAVAILABLE 5u

typedef struct MobileTraceEvent {
    uint64_t seq;
    uint16_t kind;
    uint32_t task_id;
    uint64_t monotonic_ns;
    char request_id[48];
    char label[96];
    uint64_t code;
} MobileTraceEvent;

typedef struct MobileHostCallbacks {
    void *ctx;
    uint64_t (*monotonic_ns)(void *ctx);
    uint32_t (*request_capability)(void *ctx, uint32_t cap_id);
    int (*schedule_bg_work)(void *ctx, uint32_t delay_secs, uint32_t requires_charging);
    int (*post_notification)(void *ctx, const char *title, const char *body);
    void (*set_keyboard_visible)(void *ctx, int visible);
    int (*capture_camera)(void *ctx, char *out_ref, size_t out_cap);
    int (*read_location)(void *ctx, double *out_lat, double *out_lon);
    void (*on_crash_exported)(void *ctx, const char *slimerun_path, uint64_t event_count);
} MobileHostCallbacks;

typedef struct MobileHost MobileHost;

MobileHost *mobile_host_create(const char *storage_dir, const char *platform_name, const MobileHostCallbacks *cbs);
void mobile_host_destroy(MobileHost *host);

/* Document operations (return Slime status codes). */
uint32_t mobile_host_doc_insert(MobileHost *host, const uint8_t *utf8, size_t len);
uint32_t mobile_host_doc_backspace(MobileHost *host);
uint32_t mobile_host_doc_undo(MobileHost *host);
uint32_t mobile_host_doc_redo(MobileHost *host);
uint32_t mobile_host_doc_set_cursor(MobileHost *host, uint32_t pos);
size_t mobile_host_doc_read(const MobileHost *host, uint8_t *out, size_t cap);
uint64_t mobile_host_doc_checksum(const MobileHost *host);
uint32_t mobile_host_doc_dirty(const MobileHost *host);
uint32_t mobile_host_doc_revision(const MobileHost *host);
uint32_t mobile_host_doc_saved_revision(const MobileHost *host);
uint32_t mobile_host_doc_line_count(const MobileHost *host);
uint32_t mobile_host_doc_search_count(const MobileHost *host, const uint8_t *needle, size_t len);

/* Crash-safe atomic persistence + suspend-during-write recovery (negative POSIX errnos). */
int mobile_host_save_atomic(MobileHost *host, int fault_stage, uint64_t *out_disk_checksum);
int mobile_host_load_saved_doc(MobileHost *host, uint8_t *out, size_t cap, size_t *out_len);
uint32_t mobile_host_recover_write(MobileHost *host);

/* Snapshot save/restore (exact SLMMOB01 v2 bytes shared across iOS & Android). */
size_t mobile_host_snapshot_encode(const MobileHost *host, uint8_t *out, size_t cap);
uint32_t mobile_host_snapshot_decode(MobileHost *host, const uint8_t *data, size_t len);
int mobile_host_save_snapshot(MobileHost *host);
int mobile_host_restore_snapshot(MobileHost *host);
int mobile_host_reopen_offline(MobileHost *host);

/* Lifecycle, rotation, battery pressure, device loss & offline mode. */
void mobile_host_set_lifecycle(MobileHost *host, uint32_t phase);
uint32_t mobile_host_get_lifecycle(const MobileHost *host);
void mobile_host_set_offline(MobileHost *host, int offline);
uint32_t mobile_host_get_offline(const MobileHost *host);
void mobile_host_set_battery_pressure(MobileHost *host, uint32_t level);
void mobile_host_on_rotation(MobileHost *host, float width, float height, uint32_t orientation);
void mobile_host_on_device_loss(MobileHost *host);
uint32_t mobile_host_resume_job_fallback(MobileHost *host);

/* Focus & layout / touch hit-test. */
uint32_t mobile_host_focus_set(MobileHost *host, uint32_t control_id);
uint32_t mobile_host_focus_step(MobileHost *host, int32_t delta);
uint32_t mobile_host_focus_get(const MobileHost *host);
void mobile_host_set_tab(MobileHost *host, uint32_t tab);
uint32_t mobile_host_get_tab(const MobileHost *host);

typedef struct MobileLayoutBox {
    float x, y, w, h;
} MobileLayoutBox;

typedef struct MobileHostLayout {
    MobileLayoutBox header;
    MobileLayoutBox tab_notes;
    MobileLayoutBox tab_compute;
    MobileLayoutBox tab_game;
    MobileLayoutBox editor;
    MobileLayoutBox save_btn;
    MobileLayoutBox undo_btn;
    MobileLayoutBox redo_btn;
    MobileLayoutBox compute_canvas;
    MobileLayoutBox run_job_btn;
    MobileLayoutBox cancel_job_btn;
    MobileLayoutBox cap_btn;
    float content_bottom;
    float min_target_pt;
    uint32_t orientation;
} MobileHostLayout;

MobileHostLayout mobile_host_compute_layout(
    float width, float height,
    float safe_top, float safe_bottom, float safe_left, float safe_right,
    float keyboard_inset, float font_scale, uint32_t orientation);
uint32_t mobile_host_hit_test(const MobileHostLayout *layout, uint32_t active_tab, float x, float y);
uint32_t mobile_host_a11y_role(const MobileHost *host, const MobileHostLayout *layout, uint32_t control_id, uint32_t *out_focused, uint32_t *out_enabled, MobileLayoutBox *out_box);

/* Compute job & mini-game. */
typedef struct MobileHostPoint {
    uint32_t id, x, y, capacity, closed;
} MobileHostPoint;

typedef struct MobileHostJobSummary {
    uint32_t phase;
    uint32_t backend_mode;
    uint32_t processed;
    uint32_t total_points;
    uint32_t active_chunk_size;
    uint32_t eligible_count;
    uint32_t best_id;
    uint32_t best_distance;
    uint32_t device_loss_count;
    uint32_t rotation_count;
} MobileHostJobSummary;

uint32_t mobile_host_job_start(MobileHost *host, uint32_t total_points, uint32_t chunk_size, uint32_t qx, uint32_t qy, uint32_t qr);
uint32_t mobile_host_job_step(MobileHost *host, const MobileHostPoint *points, size_t count);
void mobile_host_job_cancel(MobileHost *host);
MobileHostJobSummary mobile_host_job_summary(const MobileHost *host);

typedef struct MobileHostGameSummary {
    float paddle_x, ball_x, ball_y, ball_vx, ball_vy;
    uint32_t score, lives, ticks, paused, game_over;
} MobileHostGameSummary;

uint32_t mobile_host_game_step(MobileHost *host, float touch_x_norm, uint32_t dt_ms);
MobileHostGameSummary mobile_host_game_summary(const MobileHost *host);

/* Capabilities. */
uint32_t mobile_host_cap_request(MobileHost *host, uint32_t cap_id);
uint32_t mobile_host_cap_set(MobileHost *host, uint32_t cap_id, uint32_t status);
uint32_t mobile_host_cap_get(const MobileHost *host, uint32_t cap_id);
int mobile_host_schedule_bg(MobileHost *host, uint32_t delay_secs, uint32_t requires_charging);
int mobile_host_notify(MobileHost *host, const char *title, const char *body);
int mobile_host_camera_snap(MobileHost *host, char *out_ref, size_t out_cap);
int mobile_host_location_read(MobileHost *host, double *out_lat, double *out_lon);

/* Crash-to-replay SLMRUN02 flight recorder. */
void mobile_host_record_event(MobileHost *host, uint16_t kind, const char *request_id, const char *label, uint64_t code);
int mobile_host_export_crash_replay(MobileHost *host, const char *reason, const char *out_path);
int mobile_host_export_crash_replay_signal_safe(MobileHost *host, const char *reason, const char *out_path);
uint64_t mobile_host_trace_count(const MobileHost *host);
uint64_t mobile_host_fnv1a64(const uint8_t *data, size_t len);

/* Atomic SLMRUN02 encoding helper used by both crash handler & tests. */
int mobile_slimerun_write_file(
    const char *out_path,
    const char *platform_name,
    const char *incomplete_reason,
    const MobileTraceEvent *events,
    size_t count,
    uint64_t dropped_events);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_MOBILE_BRIDGE_H */
