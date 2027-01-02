/* Proof test for S05 shared AdmissionBudget C ABI in slime-net-ffi (secure-h3).
 * Run with: SLIME_GRANT_NET="loopback" SLIME_H3_MAX_CONNECTIONS=2
 */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>

typedef struct {
    uint64_t max_connections;
    uint64_t max_workers;
    uint64_t connections;
    uint64_t tcp;
    uint64_t udp;
    uint64_t workers;
} slime_net_admission_snapshot_t;

extern uint32_t slime_cap_net_h3_admission_acquire(uint32_t kind, uint64_t *out);
extern uint32_t slime_cap_net_h3_admission_release(uint64_t handle);
extern uint32_t slime_cap_net_h3_admission_snapshot(slime_net_admission_snapshot_t *out);
extern uint32_t slime_cap_net_h3_listen(
    const uint8_t *addr, uint64_t addr_len,
    const uint8_t *cert, uint64_t cert_len,
    const uint8_t *key, uint64_t key_len,
    uint64_t *out);

int main(void) {
    enum { ok = 0, would_block = 4, invalid_input = 9, stale_handle = 16 };
    slime_net_admission_snapshot_t snap;
    uint64_t h1 = 99, h2 = 99, h3 = 99, listener = 99;

    assert(slime_cap_net_h3_admission_snapshot(NULL) == invalid_input);
    assert(slime_cap_net_h3_admission_acquire(2, &h1) == invalid_input && h1 == 0);
    assert(slime_cap_net_h3_admission_release(9999) == stale_handle);

    assert(slime_cap_net_h3_admission_snapshot(&snap) == ok);
    assert(snap.max_connections == 2);
    assert(snap.max_workers == 2);
    assert(snap.connections == 0 && snap.tcp == 0 && snap.udp == 0);

    /* Fill both slots: 1 TCP + 1 UDP. */
    assert(slime_cap_net_h3_admission_acquire(0, &h1) == ok && h1 != 0);
    assert(slime_cap_net_h3_admission_acquire(1, &h2) == ok && h2 != 0 && h2 != h1);
    assert(slime_cap_net_h3_admission_snapshot(&snap) == ok);
    assert(snap.connections == 2 && snap.tcp == 1 && snap.udp == 1);

    /* Shared budget is full: both extra acquire and H3 listen fail closed with WouldBlock. */
    assert(slime_cap_net_h3_admission_acquire(0, &h3) == would_block && h3 == 0);
    const uint8_t addr[] = "127.0.0.1:0";
    const uint8_t bad_cert[] = {0x30, 0x00};
    assert(slime_cap_net_h3_listen(addr, sizeof(addr) - 1, bad_cert, sizeof(bad_cert), bad_cert, sizeof(bad_cert), &listener) == would_block &&
           listener == 0);

    /* Release TCP lease; double release must fail with StaleHandle. */
    assert(slime_cap_net_h3_admission_release(h1) == ok);
    assert(slime_cap_net_h3_admission_release(h1) == stale_handle);
    assert(slime_cap_net_h3_admission_snapshot(&snap) == ok);
    assert(snap.connections == 1 && snap.tcp == 0 && snap.udp == 1);

    /* Now slot is free again; acquire TCP succeeds, then release all back to zero. */
    assert(slime_cap_net_h3_admission_acquire(0, &h3) == ok && h3 != 0);
    assert(slime_cap_net_h3_admission_release(h2) == ok);
    assert(slime_cap_net_h3_admission_release(h3) == ok);
    assert(slime_cap_net_h3_admission_snapshot(&snap) == ok);
    assert(snap.connections == 0 && snap.tcp == 0 && snap.udp == 0);

    puts("PASS helium2_s05_admission");
    return 0;
}
