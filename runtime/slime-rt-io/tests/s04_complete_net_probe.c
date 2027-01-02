/* Unit test for slime_net_v1_wait_probe and slime_cap_net_wait_probe. */
#include "../slime_io_v1.h"

#include <assert.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <unistd.h>

extern uint32_t slime_cap_net_tcp_listen(uint32_t ip_be, uint32_t port, uint64_t *out_h);
extern uint32_t slime_cap_net_tcplistener_local_addr(uint64_t h, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_close(uint64_t h);
extern uint32_t slime_cap_net_tcp_connect(uint32_t ip_be, uint32_t port, uint64_t dl, uint64_t *out_h);
extern uint32_t slime_cap_net_tcpstream_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t dl, uint64_t *out_n);
extern uint32_t slime_cap_net_tcpstream_close(uint64_t h);
extern uint32_t slime_cap_net_wait_probe(
    uint64_t listener, const uint64_t *conns, uint64_t conn_count,
    uint32_t *out_kind, uint64_t *out_stream, uint64_t *out_ready_indices,
    uint64_t ready_cap, uint64_t *out_ready_count, int *out_fds, short *out_events,
    uint64_t fds_cap, uint64_t *out_fd_count, int *out_ready_flag);

int main(void) {
    /* Direct slime_net_v1_wait_probe validation and accept/ready probe. */
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    uint32_t kind = 9;
    uint64_t out_s = 0, ready[4] = {0};
    size_t rn = 0, fn = 0;
    int fds[4] = {0}, rdy = 0;
    short evs[4] = {0};
    assert(slime_net_v1_wait_probe(NULL, 0, NULL, 0, &kind, &out_s, ready, 4, &rn, fds, evs, 4, &fn, &rdy) == SLIME_IO_ERR_INVALID_INPUT);

    slime_sockaddr_t addr = { { 127, 0, 0, 1 }, 0 };
    slime_sockaddr_t bound = {0};
    uint64_t lst = 0, cli = 0, srv = 0;
    assert(slime_net_v1_tcp_listen(net, addr, &lst, &bound) == SLIME_IO_OK);
    assert(slime_net_v1_wait_probe(net, lst, NULL, 0, &kind, &out_s, ready, 4, &rn, fds, evs, 4, &fn, &rdy) == SLIME_IO_OK);
    assert(rdy == 0 && fn == 1 && fds[0] >= 0 && (evs[0] & POLLIN));

    assert(slime_net_v1_tcp_connect(net, bound, UINT64_MAX, &cli) == SLIME_IO_OK);
    struct pollfd lp = { .fd = fds[0], .events = POLLIN };
    assert(poll(&lp, 1, 1000) == 1);
    assert(slime_net_v1_wait_probe(net, lst, NULL, 0, &kind, &out_s, ready, 4, &rn, fds, evs, 4, &fn, &rdy) == SLIME_IO_OK);
    assert(rdy == 1 && kind == SLIME_WAIT_VISITOR && out_s != 0);
    srv = out_s;

    assert(slime_net_v1_wait_probe(net, 0, &srv, 1, &kind, &out_s, ready, 4, &rn, fds, evs, 4, &fn, &rdy) == SLIME_IO_OK);
    assert(rdy == 0 && fn == 1 && fds[0] >= 0);

    uint8_t msg[3] = { 7, 8, 9 };
    size_t wn = 0;
    assert(slime_net_v1_tcp_write(net, cli, msg, 3, UINT64_MAX, &wn) == SLIME_IO_OK && wn == 3);
    struct pollfd p = { .fd = fds[0], .events = POLLIN };
    assert(poll(&p, 1, 1000) == 1);
    assert(slime_net_v1_wait_probe(net, 0, &srv, 1, &kind, &out_s, ready, 4, &rn, fds, evs, 4, &fn, &rdy) == SLIME_IO_OK);
    assert(rdy == 1 && kind == SLIME_WAIT_READY && rn == 1 && ready[0] == 0);

    slime_net_v1_tcp_close(net, srv);
    slime_net_v1_tcp_close(net, cli);
    slime_net_v1_listener_close(net, lst);
    assert(slime_net_v1_wait_probe(net, lst, NULL, 0, &kind, &out_s, ready, 4, &rn, fds, evs, 4, &fn, &rdy) == SLIME_IO_ERR_STALE_HANDLE);
    slime_net_v1_destroy(net);

    /* Capability wrapper slime_cap_net_wait_probe. */
    uint64_t clst = 0, ccli = 0, csrv = 0, crn = 0, cfn = 0, cwn = 0;
    uint32_t caddr[2] = {0};
    assert(slime_cap_net_tcp_listen(0x7f000001u, 0, &clst) == 0);
    assert(slime_cap_net_tcplistener_local_addr(clst, caddr) == 0);
    assert(slime_cap_net_wait_probe(clst, NULL, 0, &kind, &out_s, ready, 4, &crn, fds, evs, 4, &cfn, &rdy) == 0);
    assert(rdy == 0 && cfn == 1);
    assert(slime_cap_net_tcp_connect(0x7f000001u, caddr[1], UINT64_MAX, &ccli) == 0);
    struct pollfd clp = { .fd = fds[0], .events = POLLIN };
    assert(poll(&clp, 1, 1000) == 1);
    assert(slime_cap_net_wait_probe(clst, NULL, 0, &kind, &out_s, ready, 4, &crn, fds, evs, 4, &cfn, &rdy) == 0);
    assert(rdy == 1 && kind == SLIME_WAIT_VISITOR && out_s != 0);
    csrv = out_s;
    assert(slime_cap_net_tcpstream_write(ccli, msg, 3, UINT64_MAX, &cwn) == 0 && cwn == 3);
    assert(slime_cap_net_wait_probe(0, &csrv, 1, &kind, &out_s, ready, 4, &crn, fds, evs, 4, &cfn, &rdy) == 0);
    /* Wait briefly for loopback delivery if not yet readable. */
    if (!rdy) {
        struct pollfd cp = { .fd = fds[0], .events = POLLIN };
        assert(poll(&cp, 1, 1000) == 1);
        assert(slime_cap_net_wait_probe(0, &csrv, 1, &kind, &out_s, ready, 4, &crn, fds, evs, 4, &cfn, &rdy) == 0);
    }
    assert(rdy == 1 && kind == SLIME_WAIT_READY && crn == 1 && ready[0] == 0);
    assert(slime_cap_net_tcpstream_close(csrv) == 0);
    assert(slime_cap_net_tcpstream_close(ccli) == 0);
    assert(slime_cap_net_tcplistener_close(clst) == 0);
    puts("S04_COMPLETE_NET_PROBE_OK");
    return 0;
}
