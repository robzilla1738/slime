/* A Windows test runs its own executable in a fresh process for each trap.
 * Only a named probe may run. Never accept a missing executable, an unknown
 * probe, a normal return, or an unrelated fault as an expected termination.
 */
#ifdef _WIN32
#include <process.h>
#include <windows.h>

static inline int expect_child_status(const wchar_t *probe, DWORD expected) {
    wchar_t path[32768];
    DWORD n = GetModuleFileNameW(NULL, path, 32768);
    if (n == 0 || n >= 32768) return 0;
    intptr_t status = _wspawnl(_P_WAIT, path, L"trap-child", probe, (const wchar_t *)NULL);
    return status != -1 && (DWORD)status == expected;
}

#define WIDE_NAME(s) L##s
#define EXPECT_CHILD(fn, code) expect_child_status(WIDE_NAME(#fn), (DWORD)(code))
#define TRAP_PROBE(fn) do { if (strcmp(argv[1], #fn) == 0) { fn(); return 99; } } while (0)
#endif
