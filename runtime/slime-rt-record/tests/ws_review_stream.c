/* Replay a valid bidirectional upgrade stream across every split boundary
 * and insert one isolated malformed header when requested. */
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

void slime_runtime_record_init(int argc, char **argv);
void slime_runtime_record_finish(int failed);
void slime_runtime_record_net_accept(uint64_t handle);
void slime_runtime_record_net_read(uint64_t handle, const uint8_t *buf, size_t n);
void slime_runtime_record_net_write(uint64_t handle, const uint8_t *buf, size_t n);
void slime_runtime_record_net_close(uint64_t handle);

int main(int argc, char **argv) {
    if (argc < 5) return 2;
    const uint64_t handle = (UINT64_C(9) << 32) | 1;
    const uint8_t request[] = "GET /feed HTTP/1.1\r\nHost: local\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    const uint8_t response[] = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    const uint8_t inbound[] = {0x02,0x80,1,2,3,4, 0x89,0x80,5,6,7,8, 0x80,0x81,1,1,1,1,99};
    const uint8_t outbound[] = {0x82,12,'u','n','i','q','u','e','_','b','y','t','e','s',0x8a,0};
    const uint8_t bad_close[] = {0x88,1,55};
    const uint8_t bad_cont[] = {0x80,0};
    const uint8_t bad_control[] = {0x09,0};
    const uint8_t unfinished[] = {0x82,126,1};
    const size_t split = strtoul(argv[4], NULL, 10);
    if (!split || split >= sizeof(inbound)) return 2;
    uint8_t upgraded[sizeof(response)];
    memcpy(upgraded, response, sizeof(response)-1);
    upgraded[sizeof(response)-1] = outbound[0];
    slime_runtime_record_init(argc, argv);
    slime_runtime_record_net_accept(handle);
    slime_runtime_record_net_read(handle, request, sizeof(request)-1);
    slime_runtime_record_net_write(handle, upgraded, sizeof(upgraded));
    slime_runtime_record_net_read(handle, inbound, split);
    slime_runtime_record_net_write(handle, outbound+1, sizeof(outbound)-1);
    slime_runtime_record_net_read(handle, inbound+split, sizeof(inbound)-split);
    if (strcmp(argv[3], "close") == 0)
        slime_runtime_record_net_write(handle, bad_close, sizeof(bad_close));
    if (strcmp(argv[3], "continuation") == 0)
        slime_runtime_record_net_write(handle, bad_cont, sizeof(bad_cont));
    if (strcmp(argv[3], "control") == 0)
        slime_runtime_record_net_write(handle, bad_control, sizeof(bad_control));
    if (strcmp(argv[3], "unfinished") == 0)
        slime_runtime_record_net_write(handle, unfinished, sizeof(unfinished));
    slime_runtime_record_net_close(handle);
    slime_runtime_record_finish(0);
    return 0;
}
