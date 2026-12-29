/*
 * E02 experiment-only synchronization recorder and replay gate.
 *
 * This file is include()d into a scratch copy of runtime/slime-rt-tasks/slime_tasks.c
 * by the experiment build wrapper. It logs only synchronization operations
 * (channel/lock call order plus task/channel wakes) and can replay a recorded
 * call order by gating each synchronization primitive entrance. It never logs
 * payload bytes, HTTP/DB data, clock values, or formatting.
 *
 * Environment:
 *   SLIME_E02_WORKERS=N       fixed worker threads (otherwise native default)
 *   SLIME_E02_LOG=PATH        record only sync order into PATH
 *   SLIME_E02_REPLAY=PATH     replay ONLY the gate-event subset of PATH
 *   SLIME_E02_TRACE=PATH      optional actual event trace in replay mode
 *   SLIME_E02_GATE_TIMEOUT_MS=N  wait budget per gated event (default 3000)
 */
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

enum {
    E02_CHAN_TRY_SEND_OWNED = 1,
    E02_CHAN_RECV_STATE = 2,
    E02_CHAN_RECV_WAIT = 3,
    E02_CHAN_SEND_WAIT = 4,
    E02_CHAN_CLOSE = 5,
    E02_CHAN_TRY_SEND = 6,
    E02_CHAN_TRY_RECV = 7,
    E02_LOCK_ACQUIRE = 8,
    E02_LOCK_RELEASE = 9,
    E02_LOCK_POLL = 10,
    E02_WAKE_TASK = 20,
    E02_WAKE_CHAN = 21
};

typedef struct {
    uint16_t kind;
    uint32_t task;
    uint32_t resource;
    uint32_t extra;
} e02_ev_t;

static pthread_mutex_t e02_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t e02_cv = PTHREAD_COND_INITIALIZER;
static int e02_init_done = 0;
static int e02_replaying = 0;
static int e02_active = 0;
static uint64_t e02_seq = 0;
static uint32_t e02_gate_timeout_ms = 3000;
static FILE *e02_out = NULL;   /* record log or replay trace */
static FILE *e02_trace = NULL; /* replay actual trace (may equal e02_out) */
static e02_ev_t *e02_gates = NULL;
static size_t e02_gate_len = 0;
static size_t e02_gate_pos = 0;

static void e02_flush_files_locked(void) {
    if (e02_out) fflush(e02_out);
    if (e02_trace && e02_trace != e02_out) fflush(e02_trace);
}

static void e02_at_exit(void) {
    pthread_mutex_lock(&e02_mu);
    e02_flush_files_locked();
    if (e02_out) {
        FILE *out = e02_out;
        if (e02_trace == out) e02_trace = NULL;
        e02_out = NULL;
        fclose(out);
    }
    if (e02_trace) {
        FILE *trace = e02_trace;
        e02_trace = NULL;
        fclose(trace);
    }
    pthread_mutex_unlock(&e02_mu);
}

static uint32_t e02_cur_tid(void) {
#if ST_HAS_FIBERS
    st_fiber_t *f = st_get_cur_fiber();
    if (f) return (uint32_t)f->tid;
#endif
    return 0u;
}

static void e02_load_replay_locked(const char *path) {
    FILE *fp = fopen(path, "r");
    if (!fp) {
        fprintf(stderr, "e02-replay-error cannot open replay log `%s`\n", path);
        fflush(stderr);
        _Exit(89);
    }
    size_t cap = 256;
    e02_gates = (e02_ev_t *)malloc(cap * sizeof(e02_ev_t));
    if (!e02_gates) {
        fclose(fp);
        fprintf(stderr, "e02-replay-error out of memory\n");
        _Exit(89);
    }
    char line[512];
    while (fgets(line, sizeof(line), fp)) {
        unsigned long long seq = 0;
        unsigned kind = 0, task = 0, resource = 0, extra = 0;
        if (sscanf(line, "%llu %u %u %u %u", &seq, &kind, &task, &resource, &extra) != 5) {
            continue;
        }
        (void)seq;
        if (kind >= E02_WAKE_TASK) continue; /* wake events are observed, not gated */
        if (e02_gate_len == cap) {
            cap *= 2;
            e02_ev_t *grown = (e02_ev_t *)realloc(e02_gates, cap * sizeof(e02_ev_t));
            if (!grown) {
                fclose(fp);
                fprintf(stderr, "e02-replay-error out of memory\n");
                _Exit(89);
            }
            e02_gates = grown;
        }
        e02_gates[e02_gate_len].kind = (uint16_t)kind;
        e02_gates[e02_gate_len].task = (uint32_t)task;
        e02_gates[e02_gate_len].resource = (uint32_t)resource;
        e02_gates[e02_gate_len].extra = (uint32_t)extra;
        e02_gate_len++;
    }
    fclose(fp);
}

static void e02_process_init(void) {
    pthread_mutex_lock(&e02_mu);
    if (e02_init_done) {
        pthread_mutex_unlock(&e02_mu);
        return;
    }
    e02_init_done = 1;
    const char *timeout_env = getenv("SLIME_E02_GATE_TIMEOUT_MS");
    if (timeout_env && *timeout_env) {
        long v = strtol(timeout_env, NULL, 10);
        if (v > 0 && v <= 600000) e02_gate_timeout_ms = (uint32_t)v;
    }
    const char *replay_path = getenv("SLIME_E02_REPLAY");
    const char *log_path = getenv("SLIME_E02_LOG");
    const char *trace_path = getenv("SLIME_E02_TRACE");
    if (replay_path && *replay_path) {
        e02_replaying = 1;
        e02_load_replay_locked(replay_path);
        if (trace_path && *trace_path) {
            e02_trace = fopen(trace_path, "w");
            if (!e02_trace) {
                fprintf(stderr, "e02-replay-error cannot open trace `%s`\n", trace_path);
                fflush(stderr);
                _Exit(89);
            }
            setvbuf(e02_trace, NULL, _IOFBF, 64 * 1024);
            e02_out = e02_trace;
        }
    } else if (log_path && *log_path) {
        e02_out = fopen(log_path, "w");
        if (!e02_out) {
            fprintf(stderr, "e02-record-error cannot open log `%s`\n", log_path);
            fflush(stderr);
            _Exit(89);
        }
        setvbuf(e02_out, NULL, _IOFBF, 64 * 1024);
    }
    e02_active = (e02_out != NULL) || e02_replaying;
    atexit(e02_at_exit);
    pthread_mutex_unlock(&e02_mu);
}

static void e02_emit_locked(uint16_t kind, uint32_t task, uint32_t resource, uint32_t extra) {
    e02_seq++;
    if (e02_out) {
        fprintf(e02_out, "%llu %u %u %u %u\n",
                (unsigned long long)e02_seq, (unsigned)kind, (unsigned)task,
                (unsigned)resource, (unsigned)extra);
        fflush(e02_out);
    }
}

static void e02_fail_gate(const char *why, const e02_ev_t *exp, uint16_t kind,
                          uint32_t task, uint32_t resource, size_t pos, size_t total) {
    fprintf(stderr,
            "e02-replay-error %s pos=%zu/%zu expected(kind=%u,task=%u,res=%u) "
            "actual(kind=%u,task=%u,res=%u)\n",
            why, pos, total,
            exp ? (unsigned)exp->kind : 0u, exp ? (unsigned)exp->task : 0u,
            exp ? (unsigned)exp->resource : 0u,
            (unsigned)kind, (unsigned)task, (unsigned)resource);
    fflush(stderr);
    e02_flush_files_locked();
    _Exit(87);
}

static void e02_gate(uint16_t kind, uint32_t resource) {
    if (!e02_init_done) e02_process_init();
    if (!e02_active) return;
    uint32_t task = e02_cur_tid();
    pthread_mutex_lock(&e02_mu);
    if (!e02_replaying) {
        e02_emit_locked(kind, task, resource, 0u);
        pthread_mutex_unlock(&e02_mu);
        return;
    }
    for (;;) {
        if (e02_gate_pos >= e02_gate_len) {
            e02_fail_gate("unexpected-extra-sync-event", NULL, kind, task, resource,
                          e02_gate_pos, e02_gate_len);
        }
        const e02_ev_t *exp = &e02_gates[e02_gate_pos];
        if (exp->kind == kind && exp->task == task && exp->resource == resource) {
            e02_gate_pos++;
            e02_emit_locked(kind, task, resource, 0u);
            pthread_cond_broadcast(&e02_cv);
            pthread_mutex_unlock(&e02_mu);
            return;
        }
        if (exp->task == task) {
            e02_fail_gate("same-task-sync-mismatch", exp, kind, task, resource,
                          e02_gate_pos, e02_gate_len);
        }
        struct timespec ts;
        clock_gettime(CLOCK_REALTIME, &ts);
        ts.tv_sec += (time_t)(e02_gate_timeout_ms / 1000u);
        ts.tv_nsec += (long)((e02_gate_timeout_ms % 1000u) * 1000000u);
        if (ts.tv_nsec >= 1000000000L) {
            ts.tv_sec += 1;
            ts.tv_nsec -= 1000000000L;
        }
        int rc = pthread_cond_timedwait(&e02_cv, &e02_mu, &ts);
        if (rc == ETIMEDOUT) {
            e02_fail_gate("gate-timeout", exp, kind, task, resource,
                          e02_gate_pos, e02_gate_len);
        }
    }
}

static void e02_wake_task(uint32_t target, uint32_t by) {
    if (!e02_active) return;
    pthread_mutex_lock(&e02_mu);
    e02_emit_locked(E02_WAKE_TASK, target, 0u, by);
    pthread_mutex_unlock(&e02_mu);
}

static void e02_wake_chan(uint32_t chan_id, uint32_t by) {
    if (!e02_active) return;
    pthread_mutex_lock(&e02_mu);
    e02_emit_locked(E02_WAKE_CHAN, 0u, chan_id, by);
    pthread_mutex_unlock(&e02_mu);
}
