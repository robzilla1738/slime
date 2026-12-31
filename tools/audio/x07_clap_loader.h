// CLAP exports clap_entry as data. Resolve it only while the library is open.
#pragma once
#include <clap/clap.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#ifdef _WIN32
#include <windows.h>
// The MSVC pthread shim remaps POSIX I/O names used by CLAP stream fields.
#undef read
#undef write
typedef HMODULE x07_library;
#else
#include <dlfcn.h>
typedef void *x07_library;
#endif

static inline void x07_close(x07_library library) {
#ifdef _WIN32
    if (FreeLibrary(library)) return;
#else
    if (dlclose(library) == 0) return;
#endif
    fputs("failed to unload CLAP library\n", stderr);
    exit(1);
}

static inline const clap_plugin_entry_t *x07_open(const char *path, x07_library *library) {
#ifdef _WIN32
    *library = LoadLibraryA(path);
    if (!*library) {
        fprintf(stderr, "LoadLibrary failed (%lu): %s\n", (unsigned long)GetLastError(), path);
        return NULL;
    }
    const clap_plugin_entry_t *entry =
        (const clap_plugin_entry_t *)(uintptr_t)GetProcAddress(*library, "clap_entry");
#else
    *library = dlopen(path, RTLD_LOCAL | RTLD_NOW);
    if (!*library) {
        fprintf(stderr, "dlopen failed: %s\n", dlerror());
        return NULL;
    }
    const clap_plugin_entry_t *entry = (const clap_plugin_entry_t *)dlsym(*library, "clap_entry");
#endif
    if (!entry) {
        fprintf(stderr, "missing clap_entry in %s\n", path);
        x07_close(*library);
        return NULL;
    }
    if (!entry->init(path)) {
        fputs("clap_entry init failed\n", stderr);
        x07_close(*library);
        return NULL;
    }
    return entry;
}
