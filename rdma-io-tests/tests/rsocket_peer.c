#include <arpa/inet.h>
#include <errno.h>
#include <rdma/rsocket.h>
#include <string.h>

int rsocket_peer_listen(uint16_t *port)
{
    struct sockaddr_in addr = {.sin_family = AF_INET};
    socklen_t len = sizeof(addr);
    int fd = rsocket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0)
        return -1;
    if (rbind(fd, (struct sockaddr *)&addr, len) ||
        rlisten(fd, 1) ||
        rgetsockname(fd, (struct sockaddr *)&addr, &len)) {
        int error = errno;
        rclose(fd);
        errno = error;
        return -1;
    }
    *port = ntohs(addr.sin_port);
    return fd;
}

int rsocket_peer_exchange(int listener, uint32_t ip, uint16_t port)
{
    struct sockaddr_in addr = {
        .sin_family = AF_INET,
        .sin_port = htons(port),
        .sin_addr.s_addr = htonl(ip),
    };
    int fd;
    if (listener >= 0) {
        fd = raccept(listener, NULL, NULL);
        int error = errno;
        rclose(listener);
        if (fd < 0)
            return error;
    } else {
        fd = rsocket(AF_INET, SOCK_STREAM, 0);
        if (fd < 0)
            return errno;
        if (rconnect(fd, (struct sockaddr *)&addr, sizeof(addr))) {
            int error = errno;
            rclose(fd);
            return error;
        }
    }

    char buf[4];
    int error = 0;
    if (rrecv(fd, buf, sizeof(buf), MSG_WAITALL) != sizeof(buf) ||
        memcmp(buf, "ping", sizeof(buf)) != 0 ||
        rsend(fd, "pong", sizeof(buf), 0) != sizeof(buf))
        error = EIO;
    if (rshutdown(fd, SHUT_WR) && !error)
        error = errno;
    rclose(fd);
    return error;
}
