/* C01 PR-2a proof test covering previously untested slime-rt-record exports:
 * slime_runtime_db_site, slime_runtime_record_attach_db, and
 * slime_runtime_record_replay_peer. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_runtime_record.c"
#include <assert.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void test_db_site(void) {
    slime_runtime_db_site("app.slime", "save_order", 42u, 7u);
    assert(s_db_site.line == 42u && s_db_site.col == 7u);
    assert(strcmp(s_db_site.file, "app.slime") == 0);
    assert(strcmp(s_db_site.func, "save_order") == 0);

    json_buf b;
    memset(&b, 0, sizeof(b));
    write_db_site_val(&b, s_db_site);
    assert(b.data && b.len > 0);
    b.data[b.len] = '\0';
    assert(strstr(b.data, "\"line\":42") != NULL);
    assert(strstr(b.data, "\"col\":7") != NULL);
    assert(strstr(b.data, "\"file\":\"app.slime\"") != NULL);
    assert(strstr(b.data, "\"func\":\"save_order\"") != NULL);
    free(b.data);

    /* Invalid / incomplete site (line==0 or NULL name) must emit JSON null. */
    slime_runtime_db_site(NULL, "save_order", 42u, 7u);
    memset(&b, 0, sizeof(b));
    write_db_site_val(&b, s_db_site);
    assert(b.data && b.len == 4u && memcmp(b.data, "null", 4u) == 0);
    free(b.data);

    slime_runtime_db_site("app.slime", "save_order", 0u, 7u);
    memset(&b, 0, sizeof(b));
    write_db_site_val(&b, s_db_site);
    assert(b.data && b.len == 4u && memcmp(b.data, "null", 4u) == 0);
    free(b.data);
}

static void test_replay_peer(void) {
    unsetenv("SLIME_RECORD_OUT");
    assert(slime_runtime_record_replay_peer(8080u) == -1);

    char base[128], peer[140], link[140];
    snprintf(base, sizeof(base), "/tmp/c01_rec_peer_%d.slimerun", (int)getpid());
    snprintf(peer, sizeof(peer), "%s.peer", base);
    snprintf(link, sizeof(link), "/tmp/c01_rec_link_%d.slimerun.peer", (int)getpid());
    unlink(peer);
    unlink(link);

    assert(setenv("SLIME_RECORD_OUT", base, 1) == 0);
    assert(slime_runtime_record_replay_peer(8080u) == -1);

    /* Truncated 1-byte file must be rejected. */
    int fd = open(peer, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    assert(fd >= 0);
    uint8_t one = 0x1f;
    assert(write(fd, &one, 1) == 1);
    close(fd);
    assert(slime_runtime_record_replay_peer(8080u) == -1);

    /* Valid 2-byte big-endian port (43210 = 0xA8CA). */
    fd = open(peer, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    assert(fd >= 0);
    uint8_t two[2] = { 0xA8, 0xCA };
    assert(write(fd, two, 2) == 2);
    close(fd);
    assert(slime_runtime_record_replay_peer(43210u) == 1);
    assert(slime_runtime_record_replay_peer(43211u) == 0);

    /* Symlink .peer must be rejected via O_NOFOLLOW. */
    char link_base[128];
    snprintf(link_base, sizeof(link_base), "/tmp/c01_rec_link_%d.slimerun", (int)getpid());
    assert(symlink(peer, link) == 0);
    assert(setenv("SLIME_RECORD_OUT", link_base, 1) == 0);
    assert(slime_runtime_record_replay_peer(43210u) == -1);

    unlink(link);
    unlink(peer);
    unsetenv("SLIME_RECORD_OUT");
}

static void test_attach_db(void) {
    /* Disabled recorder: attach_db must be a safe no-op even on an invalid handle. */
    atomic_store_explicit(&slime_record_enabled, 0, memory_order_seq_cst);
    slime_runtime_record_attach_db(0xDEADBEEFULL);

    /* Enabled recorder: attach a real :memory: SQLite connection and flush archive cleanly. */
    char out_path[128], pol_path[128];
    snprintf(out_path, sizeof(out_path), "/tmp/c01_rec_attach_%d.slimerun", (int)getpid());
    snprintf(pol_path, sizeof(pol_path), "/tmp/c01_rec_pol_%d.toml", (int)getpid());
    unlink(out_path);
    unlink(pol_path);
    FILE *pf = fopen(pol_path, "wb");
    assert(pf);
    fputs("mode = \"all\"\n", pf);
    fclose(pf);
    assert(setenv("SLIME_RECORD_OUT", out_path, 1) == 0);
    assert(setenv("SLIME_RECORD_POLICY", pol_path, 1) == 0);
    char arg0[] = "c01_cap_record_proof";
    char *argv[] = { arg0, NULL };
    slime_runtime_record_init(1, argv);
    assert(atomic_load_explicit(&slime_record_enabled, memory_order_acquire) == 1);

    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(":memory:", UINT64_MAX, &conn) == SLIME_DB_OK);
    slime_runtime_record_attach_db(conn);
    /* Run a real SQL tx after attach_db so archive proves on_store_event actually fired. */
    slime_store_handle_t tx = 0;
    assert(slime_store_v1_begin_immediate(conn, UINT64_MAX, &tx) == SLIME_DB_OK);
    uint64_t ch = 0;
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE rec_chk(x INTEGER);", UINT64_MAX, &ch) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "INSERT INTO rec_chk VALUES(7);", UINT64_MAX, &ch) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
    /* Invalid handle must fail gracefully without crashing or leaking. */
    slime_runtime_record_attach_db(0xDEADBEEFULL);
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);

    slime_runtime_record_finish(0);
    FILE *af = fopen(out_path, "rb");
    assert(af);
    assert(fseek(af, 0, SEEK_END) == 0);
    long alen = ftell(af);
    assert(alen > 0 && fseek(af, 0, SEEK_SET) == 0);
    char *abuf = (char *)malloc((size_t)alen + 1u);
    assert(abuf && fread(abuf, 1u, (size_t)alen, af) == (size_t)alen);
    abuf[alen] = '\0';
    fclose(af);
    /* Binary/JSON archive contains attached DB tx events only if attach_db wired on_store_event. */
    int saw_tx = 0;
    for (long i = 0; i + 14 <= alen; i++) {
        if (memcmp(abuf + i, "TxCommitIntent", 14) == 0 || memcmp(abuf + i, "TxOutcome", 9) == 0) {
            saw_tx = 1;
            break;
        }
    }
    assert(saw_tx);
    free(abuf);
    unlink(out_path);
    unlink(pol_path);
    unsetenv("SLIME_RECORD_OUT");
    unsetenv("SLIME_RECORD_POLICY");
}

int main(void) {
    test_db_site();
    test_replay_peer();
    test_attach_db();
    printf("ALL c01_cap_record_proof checks passed.\n");
    return 0;
}
