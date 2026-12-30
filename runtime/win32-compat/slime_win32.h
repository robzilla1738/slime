#ifndef SLIME_WIN32_H
#define SLIME_WIN32_H
/*
 * Minimal POSIX-to-Win32 compatibility layer for the native C runtimes.
 * Included only for `_WIN32` builds; POSIX builds use the system headers.
 */
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS 1
#endif
#ifndef _WINSOCK_DEPRECATED_NO_WARNINGS
#define _WINSOCK_DEPRECATED_NO_WARNINGS 1
#endif
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#pragma comment(lib, "ws2_32.lib")
#include <windows.h>
#include <io.h>
#include <direct.h>
#include <fcntl.h>
#include <process.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <errno.h>
#include <time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <stdarg.h>
#include <signal.h>

#ifndef _SSIZE_T_DEFINED
#define _SSIZE_T_DEFINED
typedef intptr_t ssize_t;
#endif
#ifndef _PID_T_DEFINED
#define _PID_T_DEFINED
typedef int pid_t;
#endif
#ifndef STDIN_FILENO
#define STDIN_FILENO 0
#define STDOUT_FILENO 1
#define STDERR_FILENO 2
#endif
#ifndef _MODE_T_DEFINED
#define _MODE_T_DEFINED
typedef int mode_t;
#endif
typedef long suseconds_t;
typedef unsigned long nfds_t;

#ifndef O_RDONLY
#define O_RDONLY 0
#endif
#ifndef O_WRONLY
#define O_WRONLY 1
#endif
#ifndef O_RDWR
#define O_RDWR 2
#endif
#ifndef O_CREAT
#define O_CREAT 0x100
#endif
#ifndef O_EXCL
#define O_EXCL 0x200
#endif
#ifndef O_TRUNC
#define O_TRUNC 0x400
#endif
#ifndef O_APPEND
#define O_APPEND 0x800
#endif
#ifndef O_NONBLOCK
#define O_NONBLOCK 0x4000
#endif
#ifndef O_CLOEXEC
#define O_CLOEXEC 0x8000
#endif
#ifndef O_NOFOLLOW
#define O_NOFOLLOW 0x10000
#endif
#ifndef O_DIRECTORY
#define O_DIRECTORY 0x20000
#endif
#ifndef O_BINARY
#define O_BINARY _O_BINARY
#endif
#ifndef F_GETFL
#define F_GETFL 3
#endif
#ifndef F_SETFL
#define F_SETFL 4
#endif
#ifndef F_GETFD
#define F_GETFD 1
#endif
#ifndef F_SETFD
#define F_SETFD 2
#endif
#ifndef FD_CLOEXEC
#define FD_CLOEXEC 1
#endif
#ifndef LOCK_EX
#define LOCK_EX 2
#endif
#ifndef LOCK_NB
#define LOCK_NB 4
#endif
#ifndef LOCK_UN
#define LOCK_UN 8
#endif
#ifndef O_ACCMODE
#define O_ACCMODE 3
#endif

#ifndef EWOULDBLOCK
#define EWOULDBLOCK EAGAIN
#endif
#ifndef EINPROGRESS
#define EINPROGRESS 115
#endif
#ifndef ECONNREFUSED
#define ECONNREFUSED 111
#endif
#ifndef ECONNRESET
#define ECONNRESET 104
#endif
#ifndef ECONNABORTED
#define ECONNABORTED 103
#endif
#ifndef ETIMEDOUT
#define ETIMEDOUT 138
#endif
#ifndef EADDRINUSE
#define EADDRINUSE 106
#endif
#ifndef ENETUNREACH
#define ENETUNREACH 128
#endif
#ifndef EHOSTUNREACH
#define EHOSTUNREACH 132
#endif
#ifndef ELOOP
#define ELOOP 114
#endif
#ifndef ENOBUFS
#define ENOBUFS 119
#endif

#ifndef S_ISREG
#define S_ISREG(m) (((m) & _S_IFMT) == _S_IFREG)
#endif
#ifndef S_ISDIR
#define S_ISDIR(m) (((m) & _S_IFMT) == _S_IFDIR)
#endif
#ifndef S_IFLNK
#define S_IFLNK 0xA000
#endif
#ifndef S_ISLNK
#define S_ISLNK(m) (((m) & _S_IFMT) == S_IFLNK)
#endif
#ifndef S_ISCHR
#define S_ISCHR(m) 0
#endif
#ifndef S_ISFIFO
#define S_ISFIFO(m) 0
#endif
#ifndef S_ISSOCK
#define S_ISSOCK(m) 0
#endif
#ifndef PATH_MAX
#define PATH_MAX 4096
#endif
#ifndef AT_SYMLINK_NOFOLLOW
#define AT_SYMLINK_NOFOLLOW 0
#endif
#ifndef AT_REMOVEDIR
#define AT_REMOVEDIR 0x200
#endif
#ifndef DT_UNKNOWN
#define DT_UNKNOWN 0
#define DT_DIR 4
#define DT_REG 8
#define DT_LNK 10
#endif
#ifndef SHUT_RD
#define SHUT_RD SD_RECEIVE
#endif
#ifndef SHUT_WR
#define SHUT_WR SD_SEND
#endif
#ifndef SHUT_RDWR
#define SHUT_RDWR SD_BOTH
#endif

/* --- WinSock initialization and error mapping --- */
static INIT_ONCE slime_wsa_once = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK slime_wsa_init_cb(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once; (void)param; (void)ctx;
    WSADATA data;
    (void)WSAStartup(MAKEWORD(2, 2), &data);
    return TRUE;
}
static inline void slime_wsa_ensure(void) {
    InitOnceExecuteOnce(&slime_wsa_once, slime_wsa_init_cb, NULL, NULL);
}
static inline int slime_wsa_to_errno(int e) {
    switch (e) {
        case WSAEWOULDBLOCK: return EWOULDBLOCK;
        case WSAEINPROGRESS: return EINPROGRESS;
        case WSAECONNREFUSED: return ECONNREFUSED;
        case WSAECONNRESET: return ECONNRESET;
        case WSAECONNABORTED: return ECONNABORTED;
        case WSAETIMEDOUT: return ETIMEDOUT;
        case WSAEADDRINUSE: return EADDRINUSE;
        case WSAENETUNREACH: return ENETUNREACH;
        case WSAEHOSTUNREACH: return EHOSTUNREACH;
        case WSAEACCES: return EACCES;
        case WSAEINVAL: return EINVAL;
        case WSAEMFILE: return EMFILE;
        case WSAENOBUFS: return ENOBUFS;
        case WSAEINTR: return EINTR;
        case WSAESHUTDOWN: return EPIPE;
        default: return EIO;
    }
}
static inline int slime_wsa_fail(void) {
    errno = slime_wsa_to_errno(WSAGetLastError());
    return -1;
}

/* --- Time --- */
#ifndef CLOCK_REALTIME
#define CLOCK_REALTIME 0
#endif
#ifndef CLOCK_MONOTONIC
#define CLOCK_MONOTONIC 1
#endif
static inline int clock_gettime(int clock_id, struct timespec *ts) {
    if (!ts) { errno = EINVAL; return -1; }
    if (clock_id == CLOCK_MONOTONIC) {
        LARGE_INTEGER freq, counter;
        QueryPerformanceFrequency(&freq);
        QueryPerformanceCounter(&counter);
        if (freq.QuadPart <= 0) { errno = EIO; return -1; }
        uint64_t ns = (uint64_t)(((double)counter.QuadPart * 1000000000.0) / (double)freq.QuadPart);
        ts->tv_sec = (time_t)(ns / 1000000000ULL);
        ts->tv_nsec = (long)(ns % 1000000000ULL);
        return 0;
    }
    FILETIME ft;
    GetSystemTimePreciseAsFileTime(&ft);
    ULARGE_INTEGER u;
    u.LowPart = ft.dwLowDateTime;
    u.HighPart = ft.dwHighDateTime;
    uint64_t total_ns = (u.QuadPart - 116444736000000000ULL) * 100ULL;
    ts->tv_sec = (time_t)(total_ns / 1000000000ULL);
    ts->tv_nsec = (long)(total_ns % 1000000000ULL);
    return 0;
}
static inline int gettimeofday(struct timeval *tv, void *tz) {
    (void)tz;
    if (!tv) { errno = EINVAL; return -1; }
    FILETIME ft;
    GetSystemTimePreciseAsFileTime(&ft);
    ULARGE_INTEGER u;
    u.LowPart = ft.dwLowDateTime;
    u.HighPart = ft.dwHighDateTime;
    uint64_t us = (u.QuadPart - 116444736000000000ULL) / 10ULL;
    tv->tv_sec = (long)(us / 1000000ULL);
    tv->tv_usec = (long)(us % 1000000ULL);
    return 0;
}
static inline int nanosleep(const struct timespec *req, struct timespec *rem) {
    if (!req) { errno = EINVAL; return -1; }
    uint64_t ns = (uint64_t)req->tv_sec * 1000000000ULL + (uint64_t)req->tv_nsec;
    DWORD ms = (DWORD)((ns + 999999ULL) / 1000000ULL);
    Sleep(ms);
    if (rem) { rem->tv_sec = 0; rem->tv_nsec = 0; }
    return 0;
}
static inline int usleep(unsigned int usec) {
    Sleep((DWORD)((usec + 999u) / 1000u));
    return 0;
}

/* --- pthread compatibility --- */
typedef SRWLOCK pthread_mutex_t;
#define PTHREAD_MUTEX_INITIALIZER SRWLOCK_INIT
typedef int pthread_mutexattr_t;
#define PTHREAD_MUTEX_ADAPTIVE_NP 0
#define PTHREAD_MUTEX_RECURSIVE 1
static inline int pthread_mutexattr_init(pthread_mutexattr_t *a) { (void)a; return 0; }
static inline int pthread_mutexattr_destroy(pthread_mutexattr_t *a) { (void)a; return 0; }
static inline int pthread_mutexattr_settype(pthread_mutexattr_t *a, int t) { (void)a; (void)t; return 0; }
static inline int pthread_mutex_init(pthread_mutex_t *m, const pthread_mutexattr_t *a) {
    (void)a; InitializeSRWLock(m); return 0;
}
static inline int pthread_mutex_destroy(pthread_mutex_t *m) { (void)m; return 0; }
static inline int pthread_mutex_lock(pthread_mutex_t *m) { AcquireSRWLockExclusive(m); return 0; }
static inline int pthread_mutex_unlock(pthread_mutex_t *m) { ReleaseSRWLockExclusive(m); return 0; }
static inline int pthread_mutex_trylock(pthread_mutex_t *m) {
    return TryAcquireSRWLockExclusive(m) ? 0 : EBUSY;
}

typedef CONDITION_VARIABLE pthread_cond_t;
#define PTHREAD_COND_INITIALIZER CONDITION_VARIABLE_INIT
typedef int pthread_condattr_t;
static inline int pthread_condattr_init(pthread_condattr_t *a) { (void)a; return 0; }
static inline int pthread_condattr_destroy(pthread_condattr_t *a) { (void)a; return 0; }
static inline int pthread_condattr_setclock(pthread_condattr_t *a, int c) { (void)a; (void)c; return 0; }
static inline int pthread_cond_init(pthread_cond_t *c, const pthread_condattr_t *a) {
    (void)a; InitializeConditionVariable(c); return 0;
}
static inline int pthread_cond_destroy(pthread_cond_t *c) { (void)c; return 0; }
static inline int pthread_cond_signal(pthread_cond_t *c) { WakeConditionVariable(c); return 0; }
static inline int pthread_cond_broadcast(pthread_cond_t *c) { WakeAllConditionVariable(c); return 0; }
static inline int pthread_cond_wait(pthread_cond_t *c, pthread_mutex_t *m) {
    SleepConditionVariableSRW(c, m, INFINITE, 0);
    return 0;
}
static inline int pthread_cond_timedwait(pthread_cond_t *c, pthread_mutex_t *m, const struct timespec *ts) {
    DWORD ms = 0;
    if (ts) {
        FILETIME ft;
        GetSystemTimeAsFileTime(&ft);
        ULARGE_INTEGER now;
        now.LowPart = ft.dwLowDateTime;
        now.HighPart = ft.dwHighDateTime;
        if (ts->tv_sec > (time_t)11644473600LL) {
            uint64_t target = ((uint64_t)ts->tv_sec - 11644473600ULL) * 10000000ULL
                + (uint64_t)ts->tv_nsec / 100ULL;
            if (target > now.QuadPart) {
                uint64_t diff = target - now.QuadPart;
                uint64_t msv = diff / 10000ULL;
                if (msv == 0) msv = 1;
                if (msv > 0x7fffffffULL) msv = 0x7fffffffULL;
                ms = (DWORD)msv;
            }
        }
    }
    if (!SleepConditionVariableSRW(c, m, ms, 0)) {
        if (GetLastError() == ERROR_TIMEOUT) return ETIMEDOUT;
        return EINVAL;
    }
    return 0;
}
static inline int pthread_cond_timedwait_relative_np(pthread_cond_t *c, pthread_mutex_t *m, const struct timespec *rel) {
    struct timespec now;
    clock_gettime(CLOCK_REALTIME, &now);
    now.tv_sec += rel->tv_sec;
    now.tv_nsec += rel->tv_nsec;
    if (now.tv_nsec >= 1000000000L) { now.tv_sec += 1; now.tv_nsec -= 1000000000L; }
    return pthread_cond_timedwait(c, m, &now);
}

typedef struct slime_rwlock {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    int readers;
    int writer;
    int waiters;
} pthread_rwlock_t;
#define PTHREAD_RWLOCK_INITIALIZER { SRWLOCK_INIT, CONDITION_VARIABLE_INIT, 0, 0, 0 }
static inline int pthread_rwlock_init(pthread_rwlock_t *l, const void *a) {
    (void)a;
    InitializeSRWLock(&l->mu);
    InitializeConditionVariable(&l->cv);
    l->readers = 0; l->writer = 0; l->waiters = 0;
    return 0;
}
static inline int pthread_rwlock_destroy(pthread_rwlock_t *l) { (void)l; return 0; }
static inline int pthread_rwlock_rdlock(pthread_rwlock_t *l) {
    AcquireSRWLockExclusive(&l->mu);
    while (l->writer || l->waiters > 0) SleepConditionVariableSRW(&l->cv, &l->mu, INFINITE, 0);
    l->readers++;
    ReleaseSRWLockExclusive(&l->mu);
    return 0;
}
static inline int pthread_rwlock_wrlock(pthread_rwlock_t *l) {
    AcquireSRWLockExclusive(&l->mu);
    l->waiters++;
    while (l->writer || l->readers > 0) SleepConditionVariableSRW(&l->cv, &l->mu, INFINITE, 0);
    l->waiters--;
    l->writer = 1;
    ReleaseSRWLockExclusive(&l->mu);
    return 0;
}
static inline int pthread_rwlock_unlock(pthread_rwlock_t *l) {
    AcquireSRWLockExclusive(&l->mu);
    if (l->writer) l->writer = 0;
    else if (l->readers > 0) l->readers--;
    WakeAllConditionVariable(&l->cv);
    ReleaseSRWLockExclusive(&l->mu);
    return 0;
}

typedef INIT_ONCE pthread_once_t;
#define PTHREAD_ONCE_INIT INIT_ONCE_STATIC_INIT
typedef struct slime_once_ctx { void (*fn)(void); } slime_once_ctx_t;
static BOOL CALLBACK slime_once_cb(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once; (void)ctx;
    ((slime_once_ctx_t *)param)->fn();
    return TRUE;
}
static inline int pthread_once(pthread_once_t *once, void (*fn)(void)) {
    slime_once_ctx_t c;
    c.fn = fn;
    InitOnceExecuteOnce(once, slime_once_cb, &c, NULL);
    return 0;
}

typedef struct slime_pthread {
    DWORD id;
    HANDLE handle;
    void *ret;
} *pthread_t;
static DWORD slime_self_key = TLS_OUT_OF_INDEXES;
static pthread_t slime_self_struct(void) {
    if (slime_self_key == TLS_OUT_OF_INDEXES) {
        DWORD k = TlsAlloc();
        if (k == TLS_OUT_OF_INDEXES) return NULL;
        if (InterlockedCompareExchange((LONG *)&slime_self_key, (LONG)k, (LONG)TLS_OUT_OF_INDEXES) != (LONG)TLS_OUT_OF_INDEXES) {
            TlsFree(k);
        }
    }
    pthread_t t = (pthread_t)TlsGetValue(slime_self_key);
    if (!t) {
        t = (pthread_t)calloc(1, sizeof(*t));
        if (!t) return NULL;
        t->id = GetCurrentThreadId();
        TlsSetValue(slime_self_key, t);
    }
    return t;
}
static inline pthread_t pthread_self(void) {
    pthread_t t = slime_self_struct();
    return t;
}
static inline int pthread_equal(pthread_t a, pthread_t b) {
    if (a == b) return 1;
    if (!a || !b) return 0;
    return a->id == b->id;
}
typedef struct slime_thread_start {
    void *(*fn)(void *);
    void *arg;
} slime_thread_start_t;
static unsigned __stdcall slime_thread_trampoline(void *raw) {
    slime_thread_start_t *s = (slime_thread_start_t *)raw;
    void *(*fn)(void *) = s->fn;
    void *arg = s->arg;
    free(s);
    (void)fn(arg);
    return 0;
}
static inline int pthread_create(pthread_t *out, const void *attr, void *(*fn)(void *), void *arg) {
    (void)attr;
    if (!out || !fn) return EINVAL;
    pthread_t t = (pthread_t)calloc(1, sizeof(*t));
    if (!t) return ENOMEM;
    slime_thread_start_t *s = (slime_thread_start_t *)malloc(sizeof(*s));
    if (!s) { free(t); return ENOMEM; }
    s->fn = fn; s->arg = arg;
    uintptr_t h = _beginthreadex(NULL, 0, slime_thread_trampoline, s, 0, NULL);
    if (!h) { free(s); free(t); return EAGAIN; }
    t->handle = (HANDLE)h;
    t->id = GetThreadId(t->handle);
    *out = t;
    return 0;
}
static inline int pthread_join(pthread_t t, void **retval) {
    if (!t || !t->handle) return EINVAL;
    WaitForSingleObject(t->handle, INFINITE);
    if (retval) *retval = t->ret;
    CloseHandle(t->handle);
    free(t);
    return 0;
}
static inline int pthread_detach(pthread_t t) {
    if (t && t->handle) { CloseHandle(t->handle); t->handle = NULL; }
    return 0;
}
static inline int pthread_setname_np(pthread_t t, const char *name) { (void)t; (void)name; return 0; }
static inline int pthread_attr_init(void *a) { (void)a; return 0; }
static inline int pthread_attr_destroy(void *a) { (void)a; return 0; }
static inline int pthread_attr_setstacksize(void *a, size_t s) { (void)a; (void)s; return 0; }

typedef struct slime_tls_key {
    DWORD idx;
    void (*dtor)(void *);
} *pthread_key_t;
typedef struct slime_tls_box {
    void *value;
    void (*dtor)(void *);
} slime_tls_box_t;
static VOID WINAPI slime_fls_dtor(PVOID pv) {
    slime_tls_box_t *b = (slime_tls_box_t *)pv;
    if (!b) return;
    if (b->dtor) b->dtor(b->value);
    free(b);
}
static inline int pthread_key_create(pthread_key_t *key, void (*dtor)(void *)) {
    if (!key) return EINVAL;
    pthread_key_t k = (pthread_key_t)calloc(1, sizeof(*k));
    if (!k) return ENOMEM;
    k->idx = FlsAlloc(slime_fls_dtor);
    if (k->idx == FLS_OUT_OF_INDEXES) { free(k); return EAGAIN; }
    k->dtor = dtor;
    *key = k;
    return 0;
}
static inline int pthread_setspecific(pthread_key_t key, const void *value) {
    if (!key) return EINVAL;
    slime_tls_box_t *b = (slime_tls_box_t *)FlsGetValue(key->idx);
    if (!value) {
        if (b) b->value = NULL;
        return 0;
    }
    if (!b) {
        b = (slime_tls_box_t *)calloc(1, sizeof(*b));
        if (!b) return ENOMEM;
        b->dtor = key->dtor;
        if (!FlsSetValue(key->idx, b)) { free(b); return EAGAIN; }
    }
    b->value = (void *)value;
    return 0;
}
static inline void *pthread_getspecific(pthread_key_t key) {
    if (!key) return NULL;
    slime_tls_box_t *b = (slime_tls_box_t *)FlsGetValue(key->idx);
    return b ? b->value : NULL;
}
static inline int pthread_key_delete(pthread_key_t key) {
    if (!key) return EINVAL;
    FlsFree(key->idx);
    free(key);
    return 0;
}

/* --- Filesystem and process helpers --- */
static inline int slime_map_winerr(DWORD e) {
    if (e == ERROR_FILE_NOT_FOUND || e == ERROR_PATH_NOT_FOUND) return ENOENT;
    if (e == ERROR_ACCESS_DENIED) return EACCES;
    if (e == ERROR_ALREADY_EXISTS || e == ERROR_FILE_EXISTS) return EEXIST;
    if (e == ERROR_DIRECTORY || e == ERROR_PATH_NOT_FOUND) return ENOTDIR;
    if (e == ERROR_SHARING_VIOLATION) return EACCES;
    if (e == ERROR_DISK_FULL) return ENOSPC;
    return EIO;
}
static inline int slime_open_dir_handle(const char *path, int follow) {
    DWORD attrs = GetFileAttributesA(path);
    if (attrs == INVALID_FILE_ATTRIBUTES) { errno = slime_map_winerr(GetLastError()); return -1; }
    if (!(attrs & FILE_ATTRIBUTE_DIRECTORY)) { errno = ENOTDIR; return -1; }
    if (!follow && (attrs & FILE_ATTRIBUTE_REPARSE_POINT)) { errno = ELOOP; return -1; }
    HANDLE h = CreateFileA(path, GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | (follow ? 0 : FILE_FLAG_OPEN_REPARSE_POINT), NULL);
    if (h == INVALID_HANDLE_VALUE) { errno = slime_map_winerr(GetLastError()); return -1; }
    if (!follow) {
        BY_HANDLE_FILE_INFORMATION info;
        if (GetFileInformationByHandle(h, &info) && (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT)) {
            CloseHandle(h); errno = ELOOP; return -1;
        }
    }
    int fd = _open_osfhandle((intptr_t)h, _O_RDONLY | _O_BINARY);
    if (fd < 0) { CloseHandle(h); errno = EMFILE; return -1; }
    return fd;
}
static inline int slime_open_no_mode(int fd) { return fd; }
static inline int slime_open_maybe_dir(const char *path, int flags, int mode) {
    if (flags & O_DIRECTORY) return slime_open_dir_handle(path, !(flags & O_NOFOLLOW));
    if ((flags & O_NOFOLLOW) || (flags & O_CREAT) == 0) {
        DWORD attrs = GetFileAttributesA(path);
        if (attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_REPARSE_POINT)) {
            errno = ELOOP; return -1;
        }
        if (attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY)) {
            errno = EACCES; return -1;
        }
    }
    int oflags = _O_BINARY;
    int acc = flags & O_ACCMODE;
    if (acc == O_WRONLY) oflags |= _O_WRONLY;
    else if (acc == O_RDWR) oflags |= _O_RDWR;
    else oflags |= _O_RDONLY;
    if (flags & O_CREAT) oflags |= _O_CREAT;
    if (flags & O_EXCL) oflags |= _O_EXCL;
    if (flags & O_TRUNC) oflags |= _O_TRUNC;
    if (flags & O_APPEND) oflags |= _O_APPEND;
    return _open(path, oflags, mode);
}
static inline int slime_open(const char *path, int flags, ...) {
    int mode = 0666;
    if (flags & O_CREAT) {
        va_list ap;
        va_start(ap, flags);
        mode = va_arg(ap, int);
        va_end(ap);
    }
    return slime_open_maybe_dir(path, flags, mode);
}
static inline int slime_close(int fd) {
    if (fd < 0) { errno = EBADF; return -1; }
    SOCKET s = (SOCKET)(intptr_t)fd;
    int type = 0, tlen = (int)sizeof(type);
    if (getsockopt(s, SOL_SOCKET, SO_TYPE, (char *)&type, &tlen) == 0) {
        return closesocket(s) == 0 ? 0 : slime_wsa_fail();
    }
    return _close(fd);
}
static inline int slime_is_socket(int fd) {
    SOCKET s = (SOCKET)(intptr_t)fd;
    int type = 0, tlen = (int)sizeof(type);
    return getsockopt(s, SOL_SOCKET, SO_TYPE, (char *)&type, &tlen) == 0;
}
static inline ssize_t slime_read(int fd, void *buf, size_t len) {
    if (slime_is_socket(fd)) {
        int n = recv((SOCKET)(intptr_t)fd, (char *)buf, (int)len, 0);
        if (n == SOCKET_ERROR) { slime_wsa_fail(); return -1; }
        return (ssize_t)n;
    }
    if (len > 0x7fffffffU) len = 0x7fffffffU;
    return (ssize_t)_read(fd, buf, (unsigned int)len);
}
static inline ssize_t slime_write(int fd, const void *buf, size_t len) {
    if (slime_is_socket(fd)) {
        int n = send((SOCKET)(intptr_t)fd, (const char *)buf, (int)len, 0);
        if (n == SOCKET_ERROR) { slime_wsa_fail(); return -1; }
        return (ssize_t)n;
    }
    if (len > 0x7fffffffU) len = 0x7fffffffU;
    return (ssize_t)_write(fd, buf, (unsigned int)len);
}
static inline int slime_fsync(int fd) {
    HANDLE h = (HANDLE)_get_osfhandle(fd);
    if (h == INVALID_HANDLE_VALUE) { errno = EBADF; return -1; }
    BY_HANDLE_FILE_INFORMATION info;
    if (GetFileInformationByHandle(h, &info)) {
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) return 0;
    }
    return _commit(fd);
}
static inline int slime_ftruncate(int fd, int64_t size) { return _chsize_s(fd, size); }
static inline int slime_fcntl(int fd, int cmd, ...) {
    if (cmd == F_SETFL) {
        va_list ap;
        va_start(ap, cmd);
        int flags = va_arg(ap, int);
        va_end(ap);
        u_long mode = (flags & O_NONBLOCK) ? 1 : 0;
        SOCKET s = (SOCKET)(intptr_t)fd;
        if (ioctlsocket(s, FIONBIO, &mode) != 0 && WSAGetLastError() != WSAENOTSOCK) {
            slime_wsa_fail();
            return -1;
        }
        return 0;
    }
    if (cmd == F_GETFL) return 0;
    if (cmd == F_GETFD) return 0;
    if (cmd == F_SETFD) return 0;
    return 0;
}
static inline int slime_pipe(int fds[2]) { return _pipe(fds, 4096, _O_BINARY); }
static inline int slime_mkdir(const char *path, mode_t mode) { (void)mode; return _mkdir(path); }
static inline int slime_rmdir(const char *path) { return _rmdir(path); }
static inline int slime_unlink(const char *path) { return _unlink(path); }
static inline int slime_rename(const char *from, const char *to) {
    if (MoveFileExA(from, to, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) return 0;
    errno = slime_map_winerr(GetLastError());
    return -1;
}
static inline int slime_chmod(const char *path, int mode) { return _chmod(path, mode); }
static inline int slime_access(const char *path, int mode) { return _access(path, mode); }
static inline int slime_getpid(void) { return _getpid(); }
static inline char *slime_getcwd(char *buf, int size) { return _getcwd(buf, size); }
static inline int slime_dup(int fd) { return _dup(fd); }
static inline int slime_dup2(int a, int b) { return _dup2(a, b); }
static inline int slime_realpath(const char *path, char *resolved) {
    if (!path || !resolved) { errno = EINVAL; return 0; }
    if (!_fullpath(resolved, path, PATH_MAX)) return 0;
    return 1;
}
static inline int slime_flock(int fd, int op) {
    HANDLE h = (HANDLE)_get_osfhandle(fd);
    if (h == INVALID_HANDLE_VALUE) { errno = EBADF; return -1; }
    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    if (op & LOCK_UN) {
        if (!UnlockFileEx(h, 0, 1, 0, &ov)) { errno = EIO; return -1; }
        return 0;
    }
    DWORD flags = LOCKFILE_EXCLUSIVE_LOCK | ((op & LOCK_NB) ? LOCKFILE_FAIL_IMMEDIATELY : 0);
    if (!LockFileEx(h, flags, 0, 1, 0, &ov)) {
        DWORD e = GetLastError();
        errno = (e == ERROR_LOCK_VIOLATION) ? EWOULDBLOCK : EIO;
        return -1;
    }
    return 0;
}

struct slime_stat_fill { DWORD attrs; ULONGLONG size; FILETIME mtime; DWORD reparse; };
static inline int slime_fill_stat(const char *path, int follow, struct stat *st) {
    if (!path || !st) { errno = EINVAL; return -1; }
    DWORD attrs = GetFileAttributesA(path);
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        DWORD e = GetLastError();
        errno = (e == ERROR_FILE_NOT_FOUND || e == ERROR_PATH_NOT_FOUND) ? ENOENT
              : (e == ERROR_ACCESS_DENIED) ? EACCES : EIO;
        return -1;
    }
    WIN32_FILE_ATTRIBUTE_DATA fad;
    if (!GetFileAttributesExA(path, GetFileExInfoStandard, &fad)) {
        errno = EIO;
        return -1;
    }
    memset(st, 0, sizeof(*st));
    int mode = S_IREAD | S_IWRITE;
    int is_link = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) && (fad.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0;
    if (is_link) {
        if (follow) {
            WIN32_FIND_DATAA fd;
            HANDLE h = FindFirstFileA(path, &fd);
            if (h != INVALID_HANDLE_VALUE) {
                FindClose(h);
                attrs = fd.dwFileAttributes;
            }
        }
    }
    if (attrs & FILE_ATTRIBUTE_DIRECTORY) mode |= _S_IFDIR;
    else mode |= _S_IFREG;
    st->st_mode = (short)mode;
    st->st_nlink = 1;
    st->st_size = (long)(((ULONGLONG)fad.nFileSizeHigh << 32) | fad.nFileSizeLow);
    ULARGE_INTEGER mt;
    mt.LowPart = fad.ftLastWriteTime.dwLowDateTime;
    mt.HighPart = fad.ftLastWriteTime.dwHighDateTime;
    st->st_mtime = (time_t)((mt.QuadPart - 116444736000000000ULL) / 10000000ULL);
    st->st_atime = st->st_mtime;
    st->st_ctime = st->st_mtime;
    return 0;
}
static inline int slime_stat(const char *path, struct stat *st) {
    return slime_fill_stat(path, 1, st);
}
static inline int slime_lstat(const char *path, struct stat *st) {
    int rc = slime_fill_stat(path, 0, st);
    if (rc == 0) {
        DWORD attrs = GetFileAttributesA(path);
        if (attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_REPARSE_POINT)) {
            st->st_mode = (short)((st->st_mode & ~_S_IFMT) | S_IFLNK | 0777);
        }
    }
    return rc;
}
static inline int slime_fstat(int fd, struct stat *st) {
    HANDLE h = (HANDLE)_get_osfhandle(fd);
    if (h == INVALID_HANDLE_VALUE) { errno = EBADF; return -1; }
    BY_HANDLE_FILE_INFORMATION info;
    if (!GetFileInformationByHandle(h, &info)) { errno = EBADF; return -1; }
    memset(st, 0, sizeof(*st));
    int mode = S_IREAD | S_IWRITE | _S_IFREG;
    if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) mode = S_IREAD | S_IWRITE | _S_IFDIR;
    st->st_mode = (short)mode;
    st->st_nlink = 1;
    st->st_size = (long)(((ULONGLONG)info.nFileSizeHigh << 32) | info.nFileSizeLow);
    ULARGE_INTEGER mt;
    mt.LowPart = info.ftLastWriteTime.dwLowDateTime;
    mt.HighPart = info.ftLastWriteTime.dwHighDateTime;
    st->st_mtime = (time_t)((mt.QuadPart - 116444736000000000ULL) / 10000000ULL);
    st->st_atime = st->st_mtime;
    st->st_ctime = st->st_mtime;
    return 0;
}

/* --- dirent compatibility --- */
struct dirent {
    char d_name[1024];
    unsigned char d_type;
};
typedef struct slime_dir {
    HANDLE handle;
    WIN32_FIND_DATAA data;
    struct dirent ent;
    int started;
    int done;
    int fd;
    char *path;
} DIR;
static inline DIR *slime_opendir(const char *path) {
    if (!path) { errno = EINVAL; return NULL; }
    size_t n_orig = strlen(path);
    size_t n = n_orig;
    char *pattern = (char *)malloc(n + 3);
    if (!pattern) { errno = ENOMEM; return NULL; }
    memcpy(pattern, path, n);
    if (n > 0 && path[n - 1] != '/' && path[n - 1] != '\\') pattern[n++] = '/';
    pattern[n++] = '*'; pattern[n] = '\0';
    WIN32_FIND_DATAA data;
    HANDLE h = FindFirstFileA(pattern, &data);
    free(pattern);
    if (h == INVALID_HANDLE_VALUE) {
        errno = (GetLastError() == ERROR_FILE_NOT_FOUND) ? ENOENT : EIO;
        return NULL;
    }
    DIR *d = (DIR *)calloc(1, sizeof(*d));
    if (!d) { FindClose(h); errno = ENOMEM; return NULL; }
    d->handle = h;
    d->data = data;
    d->started = 0;
    d->done = 0;
    d->fd = -1;
    d->path = (char *)malloc(n_orig + 1);
    if (d->path) {
        memcpy(d->path, path, n_orig);
        d->path[n_orig] = '\0';
    }
    return d;
}
static inline struct dirent *slime_readdir(DIR *d) {
    if (!d || d->done) return NULL;
    if (d->started) {
        if (!FindNextFileA(d->handle, &d->data)) { d->done = 1; return NULL; }
    } else {
        d->started = 1;
    }
    strncpy(d->ent.d_name, d->data.cFileName, sizeof(d->ent.d_name) - 1);
    d->ent.d_name[sizeof(d->ent.d_name) - 1] = '\0';
    if (d->data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) d->ent.d_type = DT_DIR;
    else if (d->data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) d->ent.d_type = DT_LNK;
    else d->ent.d_type = DT_REG;
    return &d->ent;
}
static inline int slime_closedir(DIR *d) {
    if (!d) { errno = EINVAL; return -1; }
    FindClose(d->handle);
    if (d->fd >= 0) _close(d->fd);
    free(d->path);
    free(d);
    return 0;
}
static inline int slime_dirfd(DIR *d) {
    if (!d) { errno = EINVAL; return -1; }
    if (d->fd < 0) {
        if (!d->path) { errno = EBADF; return -1; }
        d->fd = slime_open_dir_handle(d->path, 1);
    }
    return d->fd;
}
static inline int slime_link(const char *oldpath, const char *newpath) {
    if (!CreateHardLinkA(newpath, oldpath, NULL)) {
        errno = slime_map_winerr(GetLastError());
        return -1;
    }
    return 0;
}
static inline int slime_mkstemp(char *tmpl) {
    if (!tmpl) { errno = EINVAL; return -1; }
    size_t n = strlen(tmpl);
    if (n < 6 || strcmp(tmpl + n - 6, "XXXXXX") != 0) { errno = EINVAL; return -1; }
    static volatile LONG counter = 0;
    for (int attempt = 0; attempt < 128; attempt++) {
        LONG k = InterlockedIncrement(&counter);
        unsigned long mix = (unsigned long)GetTickCount64() ^ ((unsigned long)GetCurrentProcessId() << 16)
            ^ ((unsigned long)k * 2654435761UL);
        static const char alphabet[] = "abcdefghijklmnopqrstuvwxyz0123456789";
        for (int i = 0; i < 6; i++) {
            tmpl[n - 6 + (size_t)i] = alphabet[(mix >> (i * 5)) % 36u];
        }
        int fd = _open(tmpl, _O_RDWR | _O_CREAT | _O_EXCL | _O_BINARY, _S_IREAD | _S_IWRITE);
        if (fd >= 0) return fd;
        if (errno != EEXIST) return -1;
    }
    errno = EEXIST;
    return -1;
}
static inline
int slime_dirfd_path(int fd, char *path, size_t cap) {
    HANDLE h = (HANDLE)_get_osfhandle(fd);
    if (h == INVALID_HANDLE_VALUE) { errno = EBADF; return -1; }
    DWORD n = GetFinalPathNameByHandleA(h, path, (DWORD)cap, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
    if (n == 0 || n >= cap) { errno = EIO; return -1; }
    if (strncmp(path, "\\\\?\\", 4) == 0) memmove(path, path + 4, strlen(path + 4) + 1);
    return 0;
}
static inline DIR *slime_fdopendir(int fd) {
    char path[PATH_MAX];
    if (slime_dirfd_path(fd, path, sizeof(path)) != 0) return NULL;
    int close_rc = _close(fd);
    if (close_rc != 0) { errno = EBADF; return NULL; }
    return slime_opendir(path);
}

static inline int slime_join_at(int dirfd, const char *name, char *out, size_t cap) {
    char base[PATH_MAX];
    if (slime_dirfd_path(dirfd, base, sizeof(base)) != 0) return -1;
    size_t bl = strlen(base), nl = strlen(name);
    if (bl + 1 + nl + 1 > cap) { errno = ENAMETOOLONG; return -1; }
    memcpy(out, base, bl);
    if (bl > 0 && base[bl - 1] != '\\' && base[bl - 1] != '/') out[bl++] = '\\';
    memcpy(out + bl, name, nl + 1);
    return 0;
}
static inline int slime_openat(int dirfd, const char *name, int flags, ...) {
    char full[PATH_MAX];
    if (!name || !name[0] || slime_join_at(dirfd, name, full, sizeof(full)) != 0) {
        if (errno == 0) errno = EINVAL;
        return -1;
    }
    int mode = 0666;
    if (flags & O_CREAT) {
        va_list ap;
        va_start(ap, flags);
        mode = va_arg(ap, int);
        va_end(ap);
    }
    return slime_open_maybe_dir(full, flags, mode);
}
static inline int slime_fstatat(int dirfd, const char *name, struct stat *st, int flags) {
    (void)flags;
    char full[PATH_MAX];
    if (!name || !name[0] || slime_join_at(dirfd, name, full, sizeof(full)) != 0) return -1;
    return slime_fill_stat(full, 0, st);
}
static inline int slime_renameat(int olddir, const char *oldname, int newdir, const char *newname) {
    char a[PATH_MAX], b[PATH_MAX];
    if (!oldname || !newname || slime_join_at(olddir, oldname, a, sizeof(a)) != 0
        || slime_join_at(newdir, newname, b, sizeof(b)) != 0) return -1;
    return slime_rename(a, b);
}
static inline int slime_mkdirat(int dirfd, const char *name, int mode) {
    (void)mode;
    char full[PATH_MAX];
    if (!name || !name[0] || slime_join_at(dirfd, name, full, sizeof(full)) != 0) return -1;
    return _mkdir(full);
}
static inline int slime_unlinkat(int dirfd, const char *name, int flags) {
    char full[PATH_MAX];
    if (!name || !name[0] || slime_join_at(dirfd, name, full, sizeof(full)) != 0) return -1;
    DWORD attrs = GetFileAttributesA(full);
    if (attrs == INVALID_FILE_ATTRIBUTES) { errno = slime_map_winerr(GetLastError()); return -1; }
    if ((flags & AT_REMOVEDIR) || (attrs & FILE_ATTRIBUTE_DIRECTORY)) return _rmdir(full);
    return _unlink(full);
}

/* --- locale/time helpers --- */
static inline struct tm *slime_localtime_r(const time_t *t, struct tm *out) {
    return (t && out && localtime_s(out, t) == 0) ? out : NULL;
}
static inline struct tm *slime_gmtime_r(const time_t *t, struct tm *out) {
    return (t && out && gmtime_s(out, t) == 0) ? out : NULL;
}

/* --- socket compatibility --- */
static inline int slime_socket(int af, int type, int proto) {
    slime_wsa_ensure();
    /* WSA_FLAG_OVERLAPPED matches socket(); non-overlapped sockets ignore SO_RCVTIMEO. */
    SOCKET s = WSASocketA(af, type, proto, NULL, 0, WSA_FLAG_OVERLAPPED);
    if (s == INVALID_SOCKET) { slime_wsa_fail(); return -1; }
    return (int)(intptr_t)s;
}
static inline int slime_bind(int fd, const struct sockaddr *addr, socklen_t len) {
    return bind((SOCKET)(intptr_t)fd, addr, len) == 0 ? 0 : slime_wsa_fail();
}
static inline int slime_listen(int fd, int backlog) {
    return listen((SOCKET)(intptr_t)fd, backlog) == 0 ? 0 : slime_wsa_fail();
}
static inline int slime_accept(int fd, struct sockaddr *addr, socklen_t *len) {
    SOCKET s = accept((SOCKET)(intptr_t)fd, addr, len);
    if (s == INVALID_SOCKET) { slime_wsa_fail(); return -1; }
    return (int)(intptr_t)s;
}
static inline int slime_connect(int fd, const struct sockaddr *addr, socklen_t len) {
    if (connect((SOCKET)(intptr_t)fd, addr, len) == 0) return 0;
    int e = WSAGetLastError();
    if (e == WSAEWOULDBLOCK || e == WSAEINPROGRESS) {
        errno = EINPROGRESS;
        return -1;
    }
    errno = slime_wsa_to_errno(e);
    return -1;
}
static inline int slime_setsockopt(int fd, int level, int opt, const void *val, socklen_t len) {
    return setsockopt((SOCKET)(intptr_t)fd, level, opt, (const char *)val, (int)len) == 0 ? 0 : slime_wsa_fail();
}
static inline int slime_getsockopt(int fd, int level, int opt, void *val, socklen_t *len) {
    return getsockopt((SOCKET)(intptr_t)fd, level, opt, (char *)val, len) == 0 ? 0 : slime_wsa_fail();
}
static inline int slime_getsockname(int fd, struct sockaddr *addr, socklen_t *len) {
    return getsockname((SOCKET)(intptr_t)fd, addr, len) == 0 ? 0 : slime_wsa_fail();
}
static inline int slime_getpeername(int fd, struct sockaddr *addr, socklen_t *len) {
    return getpeername((SOCKET)(intptr_t)fd, addr, len) == 0 ? 0 : slime_wsa_fail();
}
static inline int slime_shutdown(int fd, int how) {
    return shutdown((SOCKET)(intptr_t)fd, how) == 0 ? 0 : slime_wsa_fail();
}
static inline ssize_t slime_send(int fd, const void *buf, size_t len, int flags) {
    int n = send((SOCKET)(intptr_t)fd, (const char *)buf, (int)len, flags);
    if (n == SOCKET_ERROR) { slime_wsa_fail(); return -1; }
    return (ssize_t)n;
}
static inline ssize_t slime_recv(int fd, void *buf, size_t len, int flags) {
    int n = recv((SOCKET)(intptr_t)fd, (char *)buf, (int)len, flags);
    if (n == SOCKET_ERROR) { slime_wsa_fail(); return -1; }
    return (ssize_t)n;
}
static inline int slime_poll(struct pollfd *fds, nfds_t nfds, int timeout) {
    int rc = WSAPoll(fds, (ULONG)nfds, timeout);
    if (rc == SOCKET_ERROR) { slime_wsa_fail(); return -1; }
    return rc;
}
static inline int slime_inet_pton(int af, const char *src, void *dst) {
    int rc = InetPtonA(af, src, dst);
    if (rc == 0) errno = EINVAL;
    return rc;
}
static inline int slime_getaddrinfo(const char *node, const char *service,
    const struct addrinfo *hints, struct addrinfo **res) {
    slime_wsa_ensure();
    return getaddrinfo(node, service, hints, res);
}

/* winsock's in_addr field aliases collide with ordinary C identifiers. */
#ifdef s_net
#undef s_net
#endif
#ifdef s_host
#undef s_host
#endif
#ifdef s_lh
#undef s_lh
#endif
#ifdef s_impno
#undef s_impno
#endif

/* --- POSIX name compatibility --- */
#define open slime_open
#define openat slime_openat
#define fstatat slime_fstatat
#define renameat slime_renameat
#define mkdirat slime_mkdirat
#define unlinkat slime_unlinkat
#define close slime_close
#define read slime_read
#define write slime_write
#define fsync slime_fsync
#define ftruncate slime_ftruncate
#define fcntl slime_fcntl
#define pipe slime_pipe
#define mkdir slime_mkdir
#define rmdir slime_rmdir
#define unlink slime_unlink
#define rename slime_rename
#define chmod slime_chmod
#define access slime_access
#define getpid slime_getpid
#define getcwd slime_getcwd
#define dup slime_dup
#define dup2 slime_dup2
#define realpath slime_realpath
#define flock slime_flock
#define lstat slime_lstat
#define fstat slime_fstat
#define opendir slime_opendir
#define readdir slime_readdir
#define closedir slime_closedir
#define dirfd slime_dirfd
#define link slime_link
#define mkstemp slime_mkstemp
#define fdopen _fdopen
#define fdopendir slime_fdopendir
#define localtime_r slime_localtime_r
#define gmtime_r slime_gmtime_r
#define socket slime_socket
#define bind slime_bind
#define listen slime_listen
#define accept slime_accept
#define connect slime_connect
#define setsockopt slime_setsockopt
#define getsockopt slime_getsockopt
#define getsockname slime_getsockname
#define getpeername slime_getpeername
#define shutdown slime_shutdown
#define send slime_send
#define recv slime_recv
#define poll slime_poll
#define inet_pton slime_inet_pton
#define getaddrinfo slime_getaddrinfo
#define strdup _strdup
#define strcasecmp _stricmp
#define strncasecmp _strnicmp
#define strtok_r strtok_s
#define srandom srand
#define random rand
#define sleep(sec) Sleep((DWORD)((sec) * 1000))
#define getpagesize() 4096

#endif /* SLIME_WIN32_H */
