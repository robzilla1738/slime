#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "slime_record.h"

extern void slime_runtime_record_init(int, char **);
extern void slime_runtime_record_finish(void);
extern void slime_runtime_record_net_accept(uint64_t);
extern void slime_runtime_record_net_read(uint64_t, const uint8_t *, size_t);
extern void slime_runtime_record_net_write(uint64_t, const uint8_t *, size_t);
extern void slime_runtime_record_net_close(uint64_t);

int main(int argc, char **argv) {
    assert(argc == 4);
    slime_runtime_record_init(3, argv);
    const uint8_t req[] = "GET / HTTP/1.1\r\nHost: site\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    const uint8_t reply[] = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
    uint8_t frame[130] = {0x82, 126, 0, 126};
    memcpy(frame + 4, "private-binary", 14);
    const uint8_t r[] = {0x81, 0x83, 1,2,3,4, 0x60,0x60,0x60};
    const uint8_t ping[] = {0x89, 0};
    uint8_t batch[sizeof(reply) + sizeof(frame)];
    size_t prefix = sizeof(reply) - 1;
    memcpy(batch, reply, prefix);
    memcpy(batch + prefix, frame, sizeof(frame));
    slime_runtime_record_net_accept(7);
    slime_runtime_record_net_read(7, req, sizeof(req)-1);
    if (!strcmp(argv[3], "large") || !strcmp(argv[3], "eof") || !strcmp(argv[3], "invalid")) {
        uint8_t hdr[10] = {0x82, 0xff, 0, 0, 0, 0, 0, 1, 0, 0};
        uint8_t body[8192] = {0};
        slime_runtime_record_net_write(7, reply, prefix);
        if (!strcmp(argv[3], "invalid")) hdr[2] = 128;
        for (size_t i = 0; i < sizeof(hdr); ++i) slime_runtime_record_net_read(7, hdr+i, 1);
        if (!strcmp(argv[3], "invalid")) {
            slime_runtime_record_net_read(7, r, sizeof(r));
        } else if (!strcmp(argv[3], "eof")) {
            slime_runtime_record_net_read(7, body, 2);
            slime_runtime_record_net_read(7, NULL, 0);
        } else {
            slime_runtime_record_net_read(7, body, 4);
            for (int i = 0; i < 8; ++i) slime_runtime_record_net_read(7, body, sizeof(body));
        }
    } else if (strcmp(argv[3], "whole") == 0) {
        slime_runtime_record_net_write(7, batch, prefix + sizeof(frame));
        slime_runtime_record_net_read(7, r, sizeof(r));
    } else {
        slime_runtime_record_net_write(7, batch, prefix + 1);
        for (size_t i = 0; i < sizeof(r); i++) {
            slime_runtime_record_net_read(7, r+i, 1);
            slime_runtime_record_net_write(7, frame+i+1, 1);
        }
        if (strcmp(argv[3], "partial") == 0 || strcmp(argv[3], "flush") == 0) {
            if (strcmp(argv[3], "partial") == 0) slime_runtime_record_net_close(7);
            slime_runtime_record_finish();
            return 0;
        }
        slime_runtime_record_net_write(7, frame+10, sizeof(frame)-10);
    }
    slime_runtime_record_net_write(7, ping, sizeof(ping));
    slime_runtime_record_net_close(7);
    slime_runtime_record_finish();
}
