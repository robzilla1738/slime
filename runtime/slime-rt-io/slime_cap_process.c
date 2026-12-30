/*
 * Generic C11 Process capability bridge (argv, env, graceful SIGINT/SIGTERM, exit).
 * Zero application policy and zero dependencies on Fs, Net, Store, TLS, or Recorder.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(_WIN32)
#include <direct.h>
#include <io.h>
#include <windows.h>
#include <shellapi.h>
#define slime_getcwd _getcwd
#else
#include <unistd.h>
#define slime_getcwd getcwd
#endif

static int s_argc = 0;
static char **s_argv = NULL;
static volatile sig_atomic_t s_shutdown_requested = 0;

static void on_shutdown_signal(int sig) {
    (void)sig;
    s_shutdown_requested = 1;
}

#if defined(_WIN32)
static void win_parse_utf8_args(void) {
    int wargc = 0;
    LPWSTR *wargv = CommandLineToArgvW(GetCommandLineW(), &wargc);
    if (!wargv || wargc <= 0) {
        return;
    }
    char **argv = (char **)calloc((size_t)wargc + 1u, sizeof(char *));
    if (!argv) {
        LocalFree(wargv);
        return;
    }
    int ok = 1;
    for (int i = 0; i < wargc; i++) {
        int need = WideCharToMultiByte(CP_UTF8, 0, wargv[i], -1, NULL, 0, NULL, NULL);
        if (need <= 0) { ok = 0; break; }
        char *u = (char *)malloc((size_t)need);
        if (!u || WideCharToMultiByte(CP_UTF8, 0, wargv[i], -1, u, need, NULL, NULL) <= 0) {
            free(u);
            ok = 0;
            break;
        }
        argv[i] = u;
    }
    LocalFree(wargv);
    if (!ok) {
        for (int i = 0; i < wargc; i++) free(argv[i]);
        free(argv);
        return;
    }
    s_argc = wargc;
    s_argv = argv;
}
#endif

void slime_cap_process_init(int argc, char **argv) {
#ifdef SLIME_BINARY_STDIO
    /* Avoid getline consuming data intended for a later binary read. */
    setvbuf(stdin, NULL, _IONBF, 0);
#endif
#if defined(_WIN32)
    win_parse_utf8_args();
    if (!s_argv) {
        s_argc = (argc > 0) ? argc : 0;
        s_argv = argv;
    }
#else
    s_argc = (argc > 0) ? argc : 0;
    s_argv = argv;
#endif
}

uint32_t slime_cap_process_arg_count(void) {
    return (uint32_t)s_argc;
}

uint32_t slime_cap_process_arg(uint32_t idx, const uint8_t **out_ptr, uint64_t *out_len) {
    if (!s_argv || idx >= (uint32_t)s_argc || !s_argv[idx]) {
        if (out_ptr) *out_ptr = NULL;
        if (out_len) *out_len = 0;
        return 1u;
    }
    const char *s = s_argv[idx];
    if (out_ptr) *out_ptr = (const uint8_t *)s;
    if (out_len) *out_len = (uint64_t)strlen(s);
    return 0u;
}

uint32_t slime_cap_process_env(
    const uint8_t *name, uint64_t len, const uint8_t **out_ptr, uint64_t *out_len) {
    if (len > 0 && !name) return 1u;
    char *key = (char *)malloc((size_t)len + 1u);
    if (!key) return 1u;
    if (len > 0) memcpy(key, name, (size_t)len);
    key[len] = '\0';
    const char *val = getenv(key);
    free(key);
    if (!val) {
        if (out_ptr) *out_ptr = NULL;
        if (out_len) *out_len = 0;
        return 1u;
    }
    if (out_ptr) *out_ptr = (const uint8_t *)val;
    if (out_len) *out_len = (uint64_t)strlen(val);
    return 0u;
}

#if defined(_WIN32)
static BOOL WINAPI on_console_ctrl(DWORD type) {
    switch (type) {
    case CTRL_C_EVENT:
    case CTRL_BREAK_EVENT:
    case CTRL_CLOSE_EVENT:
    case CTRL_SHUTDOWN_EVENT:
        s_shutdown_requested = 1;
        return TRUE;
    default:
        return FALSE;
    }
}
#endif

void slime_cap_process_install_shutdown_signals(void) {
#if defined(_WIN32)
    (void)signal(SIGINT, on_shutdown_signal);
    (void)signal(SIGTERM, on_shutdown_signal);
    (void)SetConsoleCtrlHandler(on_console_ctrl, TRUE);
#else
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = on_shutdown_signal;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = 0;
    (void)sigaction(SIGINT, &sa, NULL);
    (void)sigaction(SIGTERM, &sa, NULL);
#endif
}

uint8_t slime_cap_process_shutdown_requested(void) {
    return s_shutdown_requested ? 1u : 0u;
}

#ifdef SLIME_STORE_RECORDING
extern void slime_runtime_record_note_exit(int code);
#endif

void slime_cap_process_exit(int32_t code) {
#ifdef SLIME_STORE_RECORDING
    slime_runtime_record_note_exit((int)code);
#endif
    exit((int)code);
}

uint32_t slime_cap_process_stdin_readline(uint8_t **out_ptr, uint64_t *out_len) {
    if (out_ptr) *out_ptr = NULL;
    if (out_len) *out_len = 0u;
#if defined(_WIN32)
    size_t cap = 256u;
    size_t len = 0u;
    char *line = (char *)malloc(cap);
    if (!line) return 1u;
    for (;;) {
        int ch = fgetc(stdin);
        if (ch == EOF) {
            if (len == 0u) {
                free(line);
                return 1u;
            }
            break;
        }
        if (len + 1u >= cap) {
            if (cap >= (1u << 24)) {
                free(line);
                return 1u;
            }
            size_t next_cap = cap * 2u;
            char *grown = (char *)realloc(line, next_cap);
            if (!grown) {
                free(line);
                return 1u;
            }
            line = grown;
            cap = next_cap;
        }
        line[len++] = (char)ch;
        if (ch == '\n') break;
    }
    while (len > 0u && (line[len - 1u] == '\n' || line[len - 1u] == '\r')) {
        len--;
    }
    line[len] = '\0';
    if (out_ptr) *out_ptr = (uint8_t *)line;
    else free(line);
    if (out_len) *out_len = (uint64_t)len;
    return 0u;
#else
    char *line = NULL;
    size_t cap = 0u;
    ssize_t n = getline(&line, &cap, stdin);
    if (n < 0) {
        free(line);
        return 1u;
    }
    while (n > 0 && (line[n - 1] == '\n' || line[n - 1] == '\r')) {
        n--;
    }
    if (out_ptr) *out_ptr = (uint8_t *)line;
    else free(line);
    if (out_len) *out_len = (uint64_t)n;
    return 0u;
#endif
}

uint32_t slime_cap_process_current_dir(uint8_t **out_ptr, uint64_t *out_len) {
    if (out_ptr) *out_ptr = NULL;
    if (out_len) *out_len = 0u;
    size_t cap = 256u;
    for (;;) {
        char *buf = (char *)malloc(cap);
        if (!buf) return 1u;
        if (slime_getcwd(buf, cap)) {
            size_t len = strlen(buf);
            if (out_ptr) *out_ptr = (uint8_t *)buf;
            else free(buf);
            if (out_len) *out_len = (uint64_t)len;
            return 0u;
        }
        int err = errno;
        free(buf);
        if (err != ERANGE || cap >= (1u << 20)) return 1u;
        cap *= 2u;
    }
}

void slime_cap_process_free_buf(uint8_t *buf) {
    free(buf);
}

#ifdef SLIME_BINARY_STDIO

/* Read once. Waiting for a full buffer would deadlock request/response pipes. */
uint32_t slime_cap_process_read_bytes(uint64_t limit, uint8_t **data, uint64_t *len) {
    *data = NULL;
    *len = 0;
    if (limit > 1048576) return 14; /* LimitExceeded */
    if (!limit) return 0;
    uint8_t *buf = malloc((size_t)limit);
    if (!buf) return 14;
    long n;
    do {
#if defined(_WIN32)
        n = (long)_read(_fileno(stdin), buf, (unsigned int)limit);
#else
        n = (long)read(STDIN_FILENO, buf, (size_t)limit);
#endif
    } while (n < 0 && errno == EINTR);
    if (n <= 0) {
        free(buf);
        return n < 0 ? 8 : 0;
    }
    *data = buf;
    *len = (uint64_t)n;
    return 0;
}

uint32_t slime_cap_process_write_bytes(const uint8_t *data, uint64_t len) {
    if (len == 0) return 0;
    return fwrite(data, 1, (size_t)len, stdout) == len ? 0 : 8;
}

uint32_t slime_cap_process_flush(void) {
    return fflush(stdout) == 0 ? 0 : 8;
}
#endif
