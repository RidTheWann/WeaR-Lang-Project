/* See windows.h. Sockets, with the functions as pointers: kilat_win.h loads ws2_32.dll when a program calls
 * WSAStartup. */
#ifndef WEAR_WINDOWS_WINSOCK2_H
#define WEAR_WINDOWS_WINSOCK2_H
#include <windows.h>

typedef UINT_PTR SOCKET;
typedef unsigned u_long;
#define INVALID_SOCKET (~(SOCKET)0)

typedef struct {
    WORD wVersion, wHighVersion;
    unsigned short iMaxSockets, iMaxUdpDg;
    char *lpVendorInfo;
    char szDescription[257], szSystemStatus[129];
} WSADATA;
WRK_SIZE(WSADATA, 408);
typedef struct pollfd { SOCKET fd; SHORT events, revents; } WSAPOLLFD;
WRK_SIZE(WSAPOLLFD, 16);
struct sockaddr;
typedef struct addrinfo {
    int ai_flags, ai_family, ai_socktype, ai_protocol;
    size_t ai_addrlen;
    char *ai_canonname;
    struct sockaddr *ai_addr;
    struct addrinfo *ai_next;
} ADDRINFOA;
WRK_SIZE(ADDRINFOA, 48);

#define AF_UNSPEC 0
#define SOCK_STREAM 1
#define IPPROTO_TCP 6
#define TCP_NODELAY 1
#define FIONBIO ((int)0x8004667E)
#define POLLIN 0x300
#define POLLOUT 0x10
#define WSAEINTR 10004
#define WSAEWOULDBLOCK 10035

#define WRK_SOCKETS(X) \
    X(int, WSAStartup, (WORD version, WSADATA *data)) \
    X(int, WSAGetLastError, (void)) \
    X(int, WSAPoll, (WSAPOLLFD *fds, ULONG n, INT ms)) \
    X(int, getaddrinfo, (LPCSTR host, LPCSTR service, const ADDRINFOA *hints, ADDRINFOA **list)) \
    X(void, freeaddrinfo, (ADDRINFOA *list)) \
    X(SOCKET, socket, (int family, int type, int protocol)) \
    X(int, closesocket, (SOCKET s)) \
    X(int, ioctlsocket, (SOCKET s, int what, u_long *x)) \
    X(int, setsockopt, (SOCKET s, int level, int name, const char *value, int size)) \
    X(int, bind, (SOCKET s, const struct sockaddr *address, int size)) \
    X(int, listen, (SOCKET s, int waiting)) \
    X(SOCKET, accept, (SOCKET s, struct sockaddr *address, int *size)) \
    X(int, recv, (SOCKET s, char *data, int n, int flags)) \
    X(int, send, (SOCKET s, const char *data, int n, int flags))
#define X(result, name, parameters) static result (WINAPI *wrk_##name) parameters;
WRK_SOCKETS(X)
#undef X
static int wrk_start_sockets(WORD version, WSADATA *data);

/* Only with arguments behind them, because programs have variables of these names. */
#define WSAStartup(...) wrk_start_sockets(__VA_ARGS__)
#define WSAGetLastError() wrk_WSAGetLastError()
#define WSAPoll(...) wrk_WSAPoll(__VA_ARGS__)
#define getaddrinfo(...) wrk_getaddrinfo(__VA_ARGS__)
#define freeaddrinfo(...) wrk_freeaddrinfo(__VA_ARGS__)
#define socket(...) wrk_socket(__VA_ARGS__)
#define closesocket(...) wrk_closesocket(__VA_ARGS__)
#define ioctlsocket(...) wrk_ioctlsocket(__VA_ARGS__)
#define setsockopt(...) wrk_setsockopt(__VA_ARGS__)
#define bind(...) wrk_bind(__VA_ARGS__)
#define listen(...) wrk_listen(__VA_ARGS__)
#define accept(...) wrk_accept(__VA_ARGS__)
#define recv(...) wrk_recv(__VA_ARGS__)
#define send(...) wrk_send(__VA_ARGS__)

#endif
