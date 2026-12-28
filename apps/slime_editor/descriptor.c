// Optional macOS bridge for a cooperating editor and disk watcher.
// JavaScript owns both socket descriptors and retains its source descriptor.
#define _DARWIN_C_SOURCE
#include <node_api.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

static napi_value pair(napi_env env, napi_callback_info info) {
    (void)info;
    int sockets[2];
    if (socketpair(AF_UNIX, SOCK_DGRAM, 0, sockets) < 0) {
        napi_throw_error(env, NULL, strerror(errno));
        return NULL;
    }

    napi_value result, fd;
    if (napi_create_array_with_length(env, 2, &result) != napi_ok) goto fail;
    for (int i = 0; i < 2; i++) {
        if (fcntl(sockets[i], F_SETFD, FD_CLOEXEC) < 0 ||
            fcntl(sockets[i], F_SETFL, O_NONBLOCK) < 0) {
            napi_throw_error(env, NULL, strerror(errno));
            goto fail;
        }
        if (napi_create_int32(env, sockets[i], &fd) != napi_ok ||
            napi_set_element(env, result, i, fd) != napi_ok) goto fail;
    }
    return result;
fail:
    close(sockets[0]);
    close(sockets[1]);
    return NULL;
}

static bool send_source(int channel, int source) {
    struct sockaddr_storage address;
    socklen_t size = sizeof(address);
    int type;
    socklen_t type_size = sizeof(type);
    struct stat file;
    if (getsockname(channel, (struct sockaddr *)&address, &size) < 0 ||
        address.ss_family != AF_UNIX ||
        getsockopt(channel, SOL_SOCKET, SO_TYPE, &type, &type_size) < 0 ||
        type != SOCK_DGRAM || fstat(source, &file) < 0 || !S_ISREG(file.st_mode)) return false;

    char tag = 'S';
    struct iovec data = {.iov_base = &tag, .iov_len = 1};
    union {
        struct cmsghdr alignment;
        unsigned char bytes[CMSG_SPACE(sizeof(int))];
    } control = {0};
    struct msghdr message = {
        .msg_iov = &data, .msg_iovlen = 1,
        .msg_control = control.bytes, .msg_controllen = sizeof(control.bytes),
    };
    struct cmsghdr *header = CMSG_FIRSTHDR(&message);
    header->cmsg_level = SOL_SOCKET;
    header->cmsg_type = SCM_RIGHTS;
    header->cmsg_len = CMSG_LEN(sizeof(source));
    memcpy(CMSG_DATA(header), &source, sizeof(source));
    // A full queue or disconnected peer leaves the normal disk watcher in charge.
    return sendmsg(channel, &message, MSG_DONTWAIT | MSG_NOSIGNAL) == 1;
}

static napi_value offer(napi_env env, napi_callback_info info) {
    napi_value args[3], result;
    size_t count = 3;
    if (napi_get_cb_info(env, info, &count, args, NULL, NULL) != napi_ok) return NULL;
    int fds[2];
    bool valid = count == 2;
    for (int i = 0; valid && i < 2; i++) {
        double number;
        valid = napi_get_value_double(env, args[i], &number) == napi_ok &&
                number >= 0 && number <= INT_MAX && number == (int)number;
        if (valid) fds[i] = (int)number;
    }
    bool sent = valid && send_source(fds[0], fds[1]);
    if (napi_get_boolean(env, sent, &result) != napi_ok) return NULL;
    return result;
}

NAPI_MODULE_INIT() {
    const napi_property_descriptor methods[] = {
        {.utf8name = "pair", .method = pair},
        {.utf8name = "offer", .method = offer},
    };
    if (napi_define_properties(env, exports, 2, methods) != napi_ok) return NULL;
    return exports;
}
