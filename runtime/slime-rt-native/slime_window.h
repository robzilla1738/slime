/* Native frame presentation and event pump. */
#ifndef SLIME_WINDOW_H
#define SLIME_WINDOW_H

#include "slime_native_host.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct SlimeWindow SlimeWindow;

typedef struct SlimeWindowStats {
    uint64_t key_presses;
    uint64_t key_releases;
    uint64_t pointer_events;
    uint64_t resize_events;
    uint64_t focus_in_events;
    uint64_t focus_out_events;
    uint64_t expose_events;
    uint64_t frames_presented;
    int      focused;
    int      close_requested;
    uint32_t width;
    uint32_t height;
} SlimeWindowStats;

/* Live window lifecycle & event loop. */
const char  *slime_win_backend(void);
SlimeWindow *slime_win_open(const char *title, uint32_t width, uint32_t height);
void         slime_win_close(SlimeWindow *win);
int          slime_win_poll_events(SlimeWindow *win, SlimeInput *input, SlimeFrameBuffer *fb);
int          slime_win_present(SlimeWindow *win, const SlimeFrameBuffer *fb);
void         slime_win_get_stats(const SlimeWindow *win, SlimeWindowStats *out);

#ifdef __cplusplus
}
#endif

#endif
