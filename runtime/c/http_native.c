/* Native side of std/http.wr: an HTTP/1.1 server on one thread. poll() watches all connections;
 * wr_http_next() returns as soon as one of them has a complete request. Appended to programs that
 * import `http`.
 */

#if defined(_WIN32)
#include <winsock2.h>
#include <ws2tcpip.h>
typedef SOCKET wh_sock;
#define WH_NONE INVALID_SOCKET
#define wh_close closesocket
#define wh_poll WSAPoll
static bool wh_would_block(void) { int e = WSAGetLastError(); return e == WSAEWOULDBLOCK || e == WSAEINTR; }
static void wh_nonblock(wh_sock s) { u_long on = 1; ioctlsocket(s, FIONBIO, &on); }
#else
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <signal.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>
typedef int wh_sock;
#define WH_NONE (-1)
#define wh_close close
#define wh_poll poll
static bool wh_would_block(void) { return errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR; }
static void wh_nonblock(wh_sock s) { fcntl(s, F_SETFL, fcntl(s, F_GETFL, 0) | O_NONBLOCK); fcntl(s, F_SETFD, FD_CLOEXEC); }
#endif
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum {
    WH_CONNS = 1000,
    WH_MAX_HEAD = 64 * 1024,
    WH_MAX_BODY = 16 * 1024 * 1024,
    WH_MAX_HELD = 256 * 1024 * 1024, /* unfinished requests of all clients together */
    WH_CHUNK = 64 * 1024,
    WH_REQUEST_SECONDS = 30, /* to send a complete request, or idle between two */
    WH_REPLY_SECONDS = 60,   /* without any progress while sending */
};

typedef struct wh_conn {
    wh_sock fd;
    char *in;
    size_t in_len, in_cap, scanned; /* the head does not end before `scanned` */
    size_t head, body;     /* sizes of the current request once it is parsed */
    char *out;
    size_t out_len, out_pos;
    FILE *file;            /* rest of the response */
    int64_t file_left;
    double deadline;
    bool ready, keep, head_only;
} wh_conn;

static wh_sock wh_server = WH_NONE;
static wh_conn wh_conns[WH_CONNS];
static int wh_count, wh_turn;

bool wr_http_listen(const wr_str *host, int64_t port) {
    if (port < 0 || port > 65535 || wh_server != WH_NONE) return false;
#if defined(_WIN32)
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return false;
#else
    signal(SIGPIPE, SIG_IGN);
#endif
    char service[16];
    snprintf(service, sizeof service, "%d", (int)port);
    struct addrinfo hints, *list = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_flags = AI_PASSIVE;
    if (getaddrinfo(host->len ? host->data : NULL, service, &hints, &list) != 0) return false;
    for (struct addrinfo *a = list; a && wh_server == WH_NONE; a = a->ai_next) {
        wh_sock s = socket(a->ai_family, a->ai_socktype, a->ai_protocol);
        if (s == WH_NONE) continue;
        int on = 1;
#if !defined(_WIN32) /* on Windows this option would let two programs share the port */
        setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char *)&on, sizeof on);
#endif
        (void)on;
        if (bind(s, a->ai_addr, (int)a->ai_addrlen) == 0 && listen(s, 511) == 0) {
            wh_nonblock(s);
            wh_server = s;
        } else {
            wh_close(s);
        }
    }
    freeaddrinfo(list);
    return wh_server != WH_NONE;
}

static void wh_drop(int i) {
    wh_conn *c = &wh_conns[i];
    if (c->fd == WH_NONE) return;
    wh_close(c->fd);
    if (c->file) fclose(c->file);
    free(c->in);
    free(c->out);
    memset(c, 0, sizeof *c);
    c->fd = WH_NONE;
}

static void wh_accept(void) {
    for (;;) {
        wh_sock s = accept(wh_server, NULL, NULL);
        if (s == WH_NONE) return;
        int i = 0;
        while (i < wh_count && wh_conns[i].fd != WH_NONE) i++;
        if (i == WH_CONNS) { wh_close(s); return; }
        if (i == wh_count) wh_count++;
        wh_nonblock(s);
        int on = 1;
        setsockopt(s, IPPROTO_TCP, TCP_NODELAY, (const char *)&on, sizeof on);
        memset(&wh_conns[i], 0, sizeof wh_conns[i]);
        wh_conns[i].fd = s;
        wh_conns[i].deadline = wr_time_mono() + WH_REQUEST_SECONDS;
    }
}

static bool wh_out(wh_conn *c, const char *a, size_t na, const char *b, size_t nb) {
    char *p = malloc(na + nb + 1);
    if (!p) return false;
    memcpy(p, a, na);
    if (nb) memcpy(p + na, b, nb);
    free(c->out);
    c->out = p;
    c->out_len = na + nb;
    c->out_pos = 0;
    c->deadline = wr_time_mono() + WH_REPLY_SECONDS;
    return true;
}

/* Sends what is pending. Returns false when the connection is finished or broken. */
static bool wh_flush(wh_conn *c) {
    for (;;) {
        while (c->out_pos < c->out_len) {
            size_t n = c->out_len - c->out_pos;
            if (n > 1 << 20) n = 1 << 20;
#if defined(MSG_NOSIGNAL)
            long sent = (long)send(c->fd, c->out + c->out_pos, n, MSG_NOSIGNAL);
#else
            long sent = (long)send(c->fd, c->out + c->out_pos, (int)n, 0);
#endif
            if (sent < 0) return wh_would_block();
            c->out_pos += (size_t)sent;
            c->deadline = wr_time_mono() + WH_REPLY_SECONDS;
        }
        if (!c->file) break;
        size_t want = c->file_left < WH_CHUNK ? (size_t)c->file_left : WH_CHUNK, got = 0;
        if (want && !(c->out = realloc(c->out, WH_CHUNK))) return false;
        if (want) got = fread(c->out, 1, want, c->file);
        /* A file that became shorter breaks the announced length: end the connection. */
        if (got < want) return false;
        c->out_len = got;
        c->out_pos = 0;
        c->file_left -= (int64_t)got;
        if (c->file_left == 0) { fclose(c->file); c->file = NULL; }
    }
    free(c->out);
    c->out = NULL;
    c->out_len = c->out_pos = 0;
    return true;
}

/* Value of a header inside the request head, or NULL. `*count` is the number of occurrences. */
static const char *wh_header(const char *head, size_t len, const char *name, size_t *vlen, int *count) {
    size_t n = strlen(name);
    const char *found = NULL, *p = head, *end = head + len;
    *count = 0;
    while (p < end) {
        const char *nl = memchr(p, '\n', (size_t)(end - p));
        if (!nl) nl = end;
        if ((size_t)(nl - p) > n && p[n] == ':') {
            size_t i = 0;
            while (i < n && (p[i] | 32) == name[i]) i++;
            if (i == n) {
                const char *v = p + n + 1, *e = nl;
                while (v < e && (*v == ' ' || *v == '\t')) v++;
                while (e > v && (e[-1] == '\r' || e[-1] == ' ' || e[-1] == '\t')) e--;
                found = v;
                *vlen = (size_t)(e - v);
                ++*count;
            }
        }
        p = nl + 1;
    }
    return found;
}

/* A name that ends in a space, or a line without a name, is read differently by different servers. Behind a
 * proxy that would let a client hide a second request in the body of the first. */
static bool wh_headers_ok(const char *p, const char *end) {
    while (p < end) {
        const char *nl = memchr(p, '\n', (size_t)(end - p)), *q = p;
        if (!nl) return false;
        while (q < nl && *q != ':' && (unsigned char)*q > ' ') q++;
        if (q == p || q == nl || *q != ':') return false;
        p = nl + 1;
    }
    return true;
}

static bool wh_has(const char *v, size_t n, const char *word) {
    size_t w = strlen(word);
    for (size_t i = 0; v && i + w <= n; i++) {
        size_t k = 0;
        while (k < w && (v[i + k] | 32) == word[k]) k++;
        if (k == w) return true;
    }
    return false;
}

static void wh_refuse(wh_conn *c, const char *status) {
    char buf[160];
    int n = snprintf(buf, sizeof buf, "HTTP/1.1 %s\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", status);
    c->keep = false;
    c->in_len = c->scanned = 0;
    c->ready = false;
    c->head = 0;
    if (!wh_out(c, buf, (size_t)n, NULL, 0)) c->deadline = 0;
}

/* Looks for a complete request in the input buffer. */
static void wh_parse(wh_conn *c) {
    if (c->ready || c->out) return;
    if (!c->head) {
        /* Empty lines before a request are allowed. */
        size_t skip = 0;
        while (skip < c->in_len && (c->in[skip] == '\r' || c->in[skip] == '\n')) skip++;
        if (skip) memmove(c->in, c->in + skip, c->in_len -= skip);
        size_t end = 0, i = skip ? 0 : c->scanned;
        for (; i + 3 < c->in_len && !end; i++)
            if (!memcmp(c->in + i, "\r\n\r\n", 4)) end = i + 4;
        c->scanned = end ? 0 : i;
        if (!end || end > WH_MAX_HEAD) {
            if (c->in_len > WH_MAX_HEAD) wh_refuse(c, "431 Request Header Fields Too Large");
            return;
        }
        const char *line = memchr(c->in, '\n', end), *sp1 = memchr(c->in, ' ', end);
        const char *sp2 = sp1 ? memchr(sp1 + 1, ' ', (size_t)(c->in + end - sp1 - 1)) : NULL;
        if (!sp2 || sp2 + 9 > line || sp1 == c->in || sp2 == sp1 + 1 || memcmp(sp2 + 1, "HTTP/1.", 7) ||
            !wh_headers_ok(line + 1, c->in + end - 2)) {
            wh_refuse(c, "400 Bad Request");
            return;
        }
        bool v11 = sp2[8] != '0';
        size_t n = 0;
        int count;
        const char *v = wh_header(line + 1, (size_t)(c->in + end - line - 1), "transfer-encoding", &n, &count);
        if (v) { wh_refuse(c, "411 Length Required"); return; }
        v = wh_header(line + 1, (size_t)(c->in + end - line - 1), "content-length", &n, &count);
        size_t body = 0;
        bool bad = count > 1 || (v && n == 0) || n > 12;
        for (size_t i = 0; v && !bad && i < n; i++) {
            if (v[i] < '0' || v[i] > '9') bad = true;
            else body = body * 10 + (size_t)(v[i] - '0');
        }
        if (bad) { wh_refuse(c, "400 Bad Request"); return; }
        if (body > WH_MAX_BODY) { wh_refuse(c, "413 Content Too Large"); return; }
        v = wh_header(line + 1, (size_t)(c->in + end - line - 1), "connection", &n, &count);
        c->keep = v11 ? !wh_has(v, n, "close") : wh_has(v, n, "keep-alive");
        c->head_only = !memcmp(c->in, "HEAD ", 5);
        v = wh_header(line + 1, (size_t)(c->in + end - line - 1), "expect", &n, &count);
        if (wh_has(v, n, "100-continue") && c->in_len < end + body)
            /* A tiny interim answer; if it does not fit into the socket buffer the client just waits a moment. */
            (void)!send(c->fd, "HTTP/1.1 100 Continue\r\n\r\n", 25, 0);
        c->head = end;
        c->body = body;
    }
    if (c->in_len >= c->head + c->body) c->ready = true;
}

/* Reads what has arrived. Returns false when the connection is finished. */
static bool wh_read(wh_conn *c) {
    while (!c->ready && !c->out) {
        if (c->in_cap - c->in_len < WH_CHUNK / 4) {
            size_t cap = c->in_cap ? c->in_cap * 2 : WH_CHUNK, held = cap;
            for (int i = 0; i < wh_count; i++) held += wh_conns[i].in_cap;
            if (held > WH_MAX_HELD && cap > WH_CHUNK) { wh_refuse(c, "503 Service Unavailable"); break; }
            char *p = realloc(c->in, cap);
            if (!p) return false;
            c->in = p;
            c->in_cap = cap;
        }
        long got = (long)recv(c->fd, c->in + c->in_len, (int)(c->in_cap - c->in_len), 0);
        if (got == 0) return false;
        if (got < 0) return wh_would_block();
        c->in_len += (size_t)got;
        wh_parse(c);
    }
    return true;
}

int64_t wr_http_next(void) {
    static struct pollfd fds[WH_CONNS + 1];
    static int who[WH_CONNS + 1];
    wr_flush();
    for (;;) {
        /* Round robin, so that one busy client cannot starve the others. */
        for (int k = 0; k < wh_count; k++) {
            int i = (wh_turn + k) % wh_count;
            if (wh_conns[i].fd != WH_NONE && wh_conns[i].ready) {
                wh_turn = i + 1;
                return i;
            }
        }
        double now = wr_time_mono(), wake = now + 60;
        int n = 0;
        fds[n].fd = wh_server;
        fds[n].events = POLLIN;
        fds[n].revents = 0;
        who[n++] = -1;
        for (int i = 0; i < wh_count; i++) {
            wh_conn *c = &wh_conns[i];
            if (c->fd == WH_NONE) continue;
            if (now >= c->deadline) { wh_drop(i); continue; }
            if (c->deadline < wake) wake = c->deadline;
            fds[n].fd = c->fd;
            fds[n].events = c->out ? POLLOUT : POLLIN;
            fds[n].revents = 0;
            who[n++] = i;
        }
        while (wh_count && wh_conns[wh_count - 1].fd == WH_NONE) wh_count--;
        if (wh_poll(fds, (unsigned)n, (int)((wake - now) * 1000) + 1) <= 0) continue;
        for (int k = 1; k < n; k++) {
            if (!fds[k].revents) continue;
            wh_conn *c = &wh_conns[who[k]];
            bool alive = true;
            if (c->out) {
                alive = wh_flush(c);
                if (alive && !c->out) {
                    alive = c->keep;
                    c->deadline = wr_time_mono() + WH_REQUEST_SECONDS;
                    wh_parse(c); /* a pipelined request may be waiting already */
                }
            } else {
                alive = wh_read(c);
                if (alive && c->out) { alive = wh_flush(c); if (alive && !c->out) alive = c->keep; }
            }
            if (!alive) wh_drop(who[k]);
        }
        if (fds[0].revents) wh_accept();
    }
}

/* 0 = method, 1 = target, 2 = header lines, 3 = body */
wr_str *wr_http_part(int64_t id, int64_t what) {
    wh_conn *c = &wh_conns[id];
    const char *line = memchr(c->in, '\n', c->head), *sp1 = memchr(c->in, ' ', c->head);
    const char *sp2 = memchr(sp1 + 1, ' ', (size_t)(line - sp1 - 1));
    switch (what) {
        case 0: return wr_str_from_bytes(c->in, sp1 - c->in);
        case 1: return wr_str_from_bytes(sp1 + 1, sp2 - sp1 - 1);
        case 2: return wr_str_from_bytes(line + 1, c->in + c->head - 2 - (line + 1));
        default: return wr_str_from_bytes(c->in + c->head, (wr_len)c->body);
    }
}

static void wh_finish(wh_conn *c, const wr_str *head, int64_t length, const char *body, size_t body_len) {
    char tail[96];
    size_t t = (size_t)snprintf(tail, sizeof tail, "content-length: %lld\r\nconnection: %s\r\n\r\n", (long long)length, c->keep ? "keep-alive" : "close");
    size_t used = c->head + c->body, h = 9 + (size_t)head->len + t;
    char *text = malloc(h + 1);
    if (!text) { c->keep = false; c->deadline = 0; c->ready = false; return; }
    memcpy(text, "HTTP/1.1 ", 9);
    memcpy(text + 9, head->data, (size_t)head->len);
    memcpy(text + 9 + head->len, tail, t);
    if (c->head_only) body_len = 0;
    if (!wh_out(c, text, h, body, body_len)) c->deadline = 0;
    free(text);
    /* Keep what belongs to the next request; give back the memory of a large body. */
    memmove(c->in, c->in + used, c->in_len -= used);
    if (c->in_cap > 4 * WH_CHUNK && c->in_len < WH_CHUNK) {
        char *p = realloc(c->in, WH_CHUNK);
        if (p) { c->in = p; c->in_cap = WH_CHUNK; }
    }
    c->ready = false;
    c->head = c->body = 0;
}

/* Sends at once what the socket takes; the rest goes out from wr_http_next. */
static void wh_send(int64_t id) {
    wh_conn *c = &wh_conns[id];
    if (!c->out) return;
    if (!wh_flush(c)) { wh_drop((int)id); return; }
    if (c->out) return;
    if (!c->keep) { wh_drop((int)id); return; }
    c->deadline = wr_time_mono() + WH_REQUEST_SECONDS;
    wh_parse(c);
}

void wr_http_reply(int64_t id, int64_t status, const wr_str *head, const wr_str *body) {
    wh_conn *c = &wh_conns[id];
    (void)status;
    wh_finish(c, head, body->len, body->data, (size_t)body->len);
    wh_send(id);
}

static FILE *wh_open(const wr_str *path) {
#if defined(_WIN32)
    /* fopen() reads names in the ANSI code page; ours are UTF-8. */
    wchar_t *w = wr_wide(path);
    FILE *f = w ? _wfopen(w, L"rb") : NULL;
    free(w);
    return f;
#else
    /* Opening a named pipe would wait for its other end. */
    int fd = wr_path_ok(path) ? open(path->data, O_RDONLY | O_NONBLOCK | O_CLOEXEC) : -1;
    struct stat st;
    if (fd >= 0 && (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode))) { close(fd); fd = -1; }
    FILE *f = fd >= 0 ? fdopen(fd, "rb") : NULL;
    if (!f && fd >= 0) close(fd);
    return f;
#endif
}

bool wr_http_reply_file(int64_t id, int64_t status, const wr_str *head, const wr_str *path) {
    wh_conn *c = &wh_conns[id];
    (void)status;
    FILE *f = wh_open(path);
    if (!f) return false;
    /* A directory opens fine on POSIX but cannot be read. */
#if defined(_WIN32)
    long long size = _fseeki64(f, 0, SEEK_END) == 0 ? _ftelli64(f) : -1; /* long has 32 bits here */
#else
    long long size = fseek(f, 0, SEEK_END) == 0 ? (long long)ftell(f) : -1;
#endif
    if (size < 0 || size == 0x7FFFFFFFFFFFFFFFLL || fseek(f, 0, SEEK_SET) != 0) { fclose(f); return false; }
    wh_finish(c, head, size, NULL, 0);
    if (c->head_only || size == 0) fclose(f);
    else { c->file = f; c->file_left = size; }
    wh_send(id);
    return true;
}
