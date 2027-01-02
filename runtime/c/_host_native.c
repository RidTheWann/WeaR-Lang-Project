/* Native side of std/_host.wr: folders, file attributes, the environment, other programs. Failed calls give
 * false, "" or 0 and note the reason with wr_file_failed(). */

/* `inline`: C makes code only for the functions that the program has declared before, the ones it uses. */
inline int64_t wr_os_failure(void) { return wr_file_errno; }
inline bool wr_os_is_terminal(int64_t fd) { return wr_sys_is_terminal((int)fd); }
inline wr_str *wr_os_program(void) { return wr_argc > 0 ? wr_str_from_cstr(wr_argv[0]) : wr_empty; }

/* The end that waits for no other process. */
static bool wo_hurry;
inline void wr_os_leave(int64_t code) {
    wo_hurry = true;
    wr_exit(code);
}

/* Text that grows, without a NUL at the end. */
typedef struct { char *data; size_t len, cap; } wo_buf;

static bool wo_add(wo_buf *b, const char *data, size_t n) {
    if (b->len + n > b->cap) {
        size_t cap = b->cap * 2 + n + 4096;
        char *p = (char *)realloc(b->data, cap);
        if (!p) return false;
        b->data = p;
        b->cap = cap;
    }
    memcpy(b->data + b->len, data, n);
    b->len += n;
    return true;
}
static wr_str *wo_take(wo_buf *b) {
    if (b->len > INT32_MAX) wr_panic("out of memory", 0);
    wr_str *s = b->len ? wr_str_from_bytes(b->data, (wr_len)b->len) : wr_empty;
    free(b->data);
    memset(b, 0, sizeof *b);
    return s;
}

/* What the last program wrote. */
static wo_buf wo_texts[2];
inline wr_str *wr_os_run_text(int64_t part) { return wo_take(&wo_texts[part & 1]); }

/* Flags of wr_os_run and its results; std/_host.wr has the same numbers. */
enum { WO_ENV = 1, WO_INPUT = 2, WO_NO_INPUT = 4, WO_OUT = 8, WO_NO_OUT = 16, WO_ERR = 32, WO_NO_ERR = 64, WO_JOIN = 128 };
#define WO_NOT_STARTED ((int64_t)1 << 40)
#define WO_TIMEOUT ((int64_t)1 << 41)
#define WO_NO_FOLDER ((int64_t)1 << 42)

#if defined(_WIN32)
/* ---------------------------------------------------------------------------------- Windows */

inline wr_str *wr_os_uname(int64_t part) {
    if (part == 0) return wr_str_from_cstr("Windows");
    if (part == 1) {
        wchar_t w[256];
        DWORD n = 256;
        if (!GetComputerNameExW(ComputerNamePhysicalDnsHostname, w, &n)) return wr_empty;
        char *s = wr_narrow(w);
        wr_str *r = wr_str_from_cstr(s);
        free(s);
        return r;
    }
    if (part == 4) {
        SYSTEM_INFO info;
        GetNativeSystemInfo(&info);
        switch (info.wProcessorArchitecture) {
            case 9: return wr_str_from_cstr("AMD64");
            case 12: return wr_str_from_cstr("ARM64");
            default: return wr_str_from_cstr("x86");
        }
    }
    /* GetVersionEx does not tell the truth to programs without a manifest. */
    typedef LONG(WINAPI * version_fn)(OSVERSIONINFOW *);
    version_fn get = (version_fn)(void *)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "RtlGetVersion");
    OSVERSIONINFOW v = {.dwOSVersionInfoSize = sizeof v};
    if (!get || get(&v) != 0) return wr_empty;
    char text[64];
    if (part == 3) snprintf(text, sizeof text, "%lu.%lu.%lu", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber);
    else snprintf(text, sizeof text, "%lu", v.dwMajorVersion == 10 && v.dwBuildNumber >= 22000 ? 11ul : v.dwMajorVersion);
    return wr_str_from_cstr(text);
}

/* Links and junctions. OneDrive and others mark files and folders in the same way, which are none. */
static bool wo_is_link(HANDLE h) {
    FILE_ATTRIBUTE_TAG_INFO t;
    return GetFileInformationByHandleEx(h, FileAttributeTagInfo, &t, sizeof t) &&
           (t.ReparseTag == IO_REPARSE_TAG_SYMLINK || t.ReparseTag == IO_REPARSE_TAG_MOUNT_POINT);
}
static bool wo_info(const wr_str *path, bool follow, BY_HANDLE_FILE_INFORMATION *info, bool *link) {
    wchar_t *w = wr_wide(path);
    if (!w) return wr_file_failed();
    HANDLE h = CreateFileW(w, FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
                           FILE_FLAG_BACKUP_SEMANTICS | (follow ? 0 : FILE_FLAG_OPEN_REPARSE_POINT), NULL);
    free(w);
    if (h == INVALID_HANDLE_VALUE) return wr_file_failed();
    bool ok = GetFileInformationByHandle(h, info) || wr_file_failed();
    *link = ok && !follow && (info->dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) && wo_is_link(h);
    CloseHandle(h);
    return ok;
}
inline int64_t wr_os_kind(const wr_str *path, bool follow) {
    BY_HANDLE_FILE_INFORMATION i;
    bool link;
    if (!path->len || !wo_info(path, follow, &i, &link)) return 0;
    if (link) return 3;
    return i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY ? 2 : 1;
}
static double wo_seconds(FILETIME t) {
    return (double)(int64_t)(((uint64_t)t.dwHighDateTime << 32 | t.dwLowDateTime) - 116444736000000000ull) / 1e7;
}
inline wr_str *wr_os_stat(const wr_str *path, bool follow) {
    BY_HANDLE_FILE_INFORMATION i;
    bool link;
    if (!wo_info(path, follow, &i, &link)) return wr_empty;
    int mode = link ? 0120000 : i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY ? 0040111 : 0100000;
    mode |= i.dwFileAttributes & FILE_ATTRIBUTE_READONLY ? 0444 : 0666;
    char text[256];
    snprintf(text, sizeof text, "%d %lld %lu %lu 0 0 %lld %.7f %.7f %.7f", mode,
             (long long)((uint64_t)(i.nFileIndexHigh & 0x7FFFFFFF) << 32 | i.nFileIndexLow), i.dwVolumeSerialNumber,
             i.nNumberOfLinks, (long long)((uint64_t)i.nFileSizeHigh << 32 | i.nFileSizeLow), wo_seconds(i.ftLastAccessTime),
             wo_seconds(i.ftLastWriteTime), wo_seconds(i.ftCreationTime));
    return wr_str_from_cstr(text);
}

/* The library writes paths with `/`. */
static wr_str *wo_path(const wchar_t *w) {
    if (!wcsncmp(w, L"\\\\?\\", 4) && wcsncmp(w, L"\\\\?\\UNC\\", 8)) w += 4;
    char *s = wr_narrow(w);
    for (char *p = s; *p; p++) if (*p == '\\') *p = '/';
    wr_str *r = wr_str_from_cstr(s);
    free(s);
    return r;
}
inline wr_str *wr_os_cwd(void) {
    DWORD n = GetCurrentDirectoryW(0, NULL);
    wchar_t *w = (wchar_t *)malloc(((size_t)n + 1) * sizeof(wchar_t));
    if (!w) wr_oom();
    wr_str *r = n && GetCurrentDirectoryW(n, w) < n ? wo_path(w) : (wr_file_failed(), wr_empty);
    free(w);
    return r;
}

#define WO_CALL1(NAME, CALL) \
    inline bool NAME(const wr_str *path) { \
        wchar_t *w = wr_wide(path); \
        bool ok = (w && CALL) || wr_file_failed(); \
        free(w); \
        return ok; \
    }
WO_CALL1(wr_os_chdir, SetCurrentDirectoryW(w))
WO_CALL1(wr_os_rmdir, RemoveDirectoryW(w))
inline bool wr_os_mkdir(const wr_str *path, int64_t mode) {
    (void)mode;
    wchar_t *w = wr_wide(path);
    bool ok = (w && CreateDirectoryW(w, NULL)) || wr_file_failed();
    free(w);
    return ok;
}
inline bool wr_os_rename(const wr_str *from, const wr_str *to, bool replace) {
    wchar_t *a = wr_wide(from), *b = wr_wide(to);
    bool ok = (a && b && MoveFileExW(a, b, replace ? MOVEFILE_REPLACE_EXISTING : 0)) || wr_file_failed();
    free(a);
    free(b);
    return ok;
}
inline bool wr_os_copy(const wr_str *from, const wr_str *to) {
    wchar_t *a = wr_wide(from), *b = wr_wide(to);
    bool ok = (a && b && CopyFileW(a, b, FALSE)) || wr_open_failed(from);
    if (!ok && b && wr_file_errno == 13 && wr_is_dir(b)) wr_file_errno = 21;
    free(a);
    free(b);
    return ok;
}
inline bool wr_os_chmod(const wr_str *path, int64_t mode) {
    wchar_t *w = wr_wide(path);
    DWORD a = w ? GetFileAttributesW(w) : INVALID_FILE_ATTRIBUTES;
    bool ok = a != INVALID_FILE_ATTRIBUTES
        && SetFileAttributesW(w, mode & 0200 ? a & ~(DWORD)FILE_ATTRIBUTE_READONLY : a | FILE_ATTRIBUTE_READONLY);
    if (!ok) wr_file_failed();
    free(w);
    return ok;
}
static FILETIME wo_filetime(double t) {
    uint64_t v = (uint64_t)(int64_t)(t * 1e7) + 116444736000000000ull;
    return (FILETIME){.dwLowDateTime = (DWORD)v, .dwHighDateTime = (DWORD)(v >> 32)};
}
inline bool wr_os_utime(const wr_str *path, double access, double change) {
    wchar_t *w = wr_wide(path);
    HANDLE h = !w ? INVALID_HANDLE_VALUE
                  : CreateFileW(w, FILE_WRITE_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL,
                                OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    free(w);
    if (h == INVALID_HANDLE_VALUE) return wr_file_failed();
    FILETIME a = wo_filetime(access), c = wo_filetime(change);
    bool ok = SetFileTime(h, NULL, &a, &c) || wr_file_failed();
    CloseHandle(h);
    return ok;
}
inline bool wr_os_symlink(const wr_str *target, const wr_str *link, bool folder) {
    wchar_t *a = wr_wide(target), *b = wr_wide(link);
    if (a) for (wchar_t *p = a; *p; p++) if (*p == L'/') *p = L'\\';
    /* 2: allowed without administrator rights when Windows is in developer mode */
    bool ok = (a && b && CreateSymbolicLinkW(b, a, (folder ? 1 : 0) | 2)) || wr_file_failed();
    free(a);
    free(b);
    return ok;
}
inline wr_str *wr_os_realpath(const wr_str *path) {
    wchar_t *w = wr_wide(path);
    HANDLE h = !w ? INVALID_HANDLE_VALUE
                  : CreateFileW(w, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
                                FILE_FLAG_BACKUP_SEMANTICS, NULL);
    free(w);
    if (h == INVALID_HANDLE_VALUE) return wr_file_failed(), wr_empty;
    wr_str *r = wr_empty;
    DWORD n = GetFinalPathNameByHandleW(h, NULL, 0, 0);
    wchar_t *full = (wchar_t *)malloc(((size_t)n + 1) * sizeof(wchar_t));
    if (full && n && GetFinalPathNameByHandleW(h, full, n + 1, 0) <= n) r = wo_path(full);
    else wr_file_failed();
    free(full);
    CloseHandle(h);
    return r;
}
/* What a link holds, REPARSE_DATA_BUFFER, is only in the headers for drivers. */
typedef struct { DWORD tag; WORD size, reserved, real_at, real_size, shown_at, shown_size; wchar_t text[8000]; } wo_link;

inline wr_str *wr_os_readlink(const wr_str *path) {
    wchar_t *w = wr_wide(path);
    HANDLE h = !w ? INVALID_HANDLE_VALUE
                  : CreateFileW(w, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
                                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
    free(w);
    if (h == INVALID_HANDLE_VALUE) return wr_file_failed(), wr_empty;
    DWORD n = 0, read_link = 0x900A8, symbolic = 0xA000000C, junction = 0xA0000003;
    wr_str *r = wr_empty;
    wo_link *l = (wo_link *)calloc(1, sizeof(wo_link) + sizeof(wchar_t));
    if (!l) wr_oom();
    if (DeviceIoControl(h, read_link, NULL, 0, l, sizeof *l, &n, NULL) && (l->tag == symbolic || l->tag == junction)) {
        size_t at = l->shown_size ? l->shown_at : l->real_at, size = l->shown_size ? l->shown_size : l->real_size;
        /* a symbolic link has 4 bytes of flags before its text */
        wchar_t *text = l->text + (l->tag == symbolic ? 2 : 0) + at / sizeof(wchar_t);
        text[size / sizeof(wchar_t)] = 0;
        r = wo_path(text);
    } else {
        wr_file_errno = 22;
    }
    free(l);
    CloseHandle(h);
    return r;
}
inline bool wr_os_access(const wr_str *path, int64_t mode) {
    wchar_t *w = wr_wide(path);
    DWORD a = w ? GetFileAttributesW(w) : INVALID_FILE_ATTRIBUTES;
    if (a == INVALID_FILE_ATTRIBUTES) wr_file_failed();
    free(w);
    if (a == INVALID_FILE_ATTRIBUTES) return false;
    if ((mode & 2) && (a & FILE_ATTRIBUTE_READONLY) && !(a & FILE_ATTRIBUTE_DIRECTORY)) {
        wr_file_errno = 13;
        return false;
    }
    return true;
}
inline bool wr_os_create(const wr_str *path) { return wr_store_file(path, "", 0, 2); }

inline wr_str *wr_os_environ(void) {
    wo_buf b = {0};
    wchar_t *all = GetEnvironmentStringsW();
    for (wchar_t *p = all; p && *p; p += wcslen(p) + 1) {
        if (*p == L'=') continue; /* current folders of the drives */
        char *s = wr_narrow(p);
        bool ok = (!b.len || wo_add(&b, "", 1)) && wo_add(&b, s, strlen(s));
        free(s);
        if (!ok) wr_oom();
    }
    if (all) FreeEnvironmentStringsW(all);
    return wo_take(&b);
}
inline bool wr_os_setenv(const wr_str *name, const wr_str *value) {
    wchar_t *a = wr_wide(name), *b = wr_wide(value);
    bool ok = (a && b && SetEnvironmentVariableW(a, b)) || wr_file_failed();
    free(a);
    free(b);
    return ok;
}
WO_CALL1(wr_os_unsetenv, (SetEnvironmentVariableW(w, NULL) || GetLastError() == ERROR_ENVVAR_NOT_FOUND))

inline int64_t wr_os_terminal(void) {
    CONSOLE_SCREEN_BUFFER_INFO i;
    if (!GetConsoleScreenBufferInfo(wr_handle(1), &i)) return 0;
    return (int64_t)(i.srWindow.Right - i.srWindow.Left + 1) << 16 | (i.srWindow.Bottom - i.srWindow.Top + 1);
}
inline int64_t wr_os_pid(void) { return GetCurrentProcessId(); }
inline int64_t wr_os_cpus(void) {
    SYSTEM_INFO info;
    GetNativeSystemInfo(&info);
    return info.dwNumberOfProcessors;
}

/* One end of a pipe with a thread of its own, because Windows cannot wait for several pipes. */
typedef struct { HANDLE pipe, thread; wo_buf *in; const char *out; size_t left; } wo_pipe;

static DWORD WINAPI wo_pump(LPVOID arg) {
    wo_pipe *p = (wo_pipe *)arg;
    char part[16384];
    DWORD n = 0;
    if (p->in) {
        while (ReadFile(p->pipe, part, sizeof part, &n, NULL) && n)
            if (!wo_add(p->in, part, n)) break;
    } else {
        while (p->left && WriteFile(p->pipe, p->out, p->left > 16384 ? 16384 : (DWORD)p->left, &n, NULL) && n) {
            p->out += n;
            p->left -= n;
        }
    }
    CloseHandle(p->pipe);
    return 0;
}

/* The end for the child can be inherited, ours cannot. */
static bool wo_open_pipe(wo_pipe *p, HANDLE *child, bool child_reads) {
    SECURITY_ATTRIBUTES share = {sizeof share, NULL, TRUE};
    HANDLE r, w;
    if (!CreatePipe(&r, &w, &share, 0)) return false;
    *child = child_reads ? r : w;
    p->pipe = child_reads ? w : r;
    SetHandleInformation(p->pipe, HANDLE_FLAG_INHERIT, 0);
    return true;
}
static HANDLE wo_nothing(void) {
    SECURITY_ATTRIBUTES share = {sizeof share, NULL, TRUE};
    return CreateFileW(L"NUL", GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, &share, OPEN_EXISTING, 0, NULL);
}
static HANDLE wo_inherit(int fd) {
    HANDLE copy = NULL, h = wr_handle(fd), self = GetCurrentProcess();
    if (!h || h == INVALID_HANDLE_VALUE || !DuplicateHandle(self, h, self, &copy, 0, TRUE, DUPLICATE_SAME_ACCESS)) return wo_nothing();
    return copy;
}

/* The rules by which programs take their command line apart. */
static bool wo_quote(wo_buf *line, const char *arg, size_t n) {
    bool quotes = !n || memchr(arg, ' ', n) || memchr(arg, '\t', n) || memchr(arg, '"', n), ok = true;
    if (line->len) ok = wo_add(line, " ", 1);
    if (quotes) ok = ok && wo_add(line, "\"", 1);
    size_t slashes = 0;
    for (size_t i = 0; i < n && ok; i++) {
        if (arg[i] == '"') for (size_t k = 0; k <= slashes && ok; k++) ok = wo_add(line, "\\", 1);
        slashes = arg[i] == '\\' ? slashes + 1 : 0;
        ok = ok && wo_add(line, arg + i, 1);
    }
    if (quotes) {
        for (size_t k = 0; k < slashes && ok; k++) ok = wo_add(line, "\\", 1);
        ok = ok && wo_add(line, "\"", 1);
    }
    return ok;
}
static wchar_t *wo_wide(const char *s, size_t n) {
    wchar_t *w = (wchar_t *)malloc((n + 2) * sizeof(wchar_t));
    if (!w) wr_oom();
    int k = n ? MultiByteToWideChar(CP_UTF8, 0, s, (int)n, w, (int)n) : 0;
    w[k] = w[k + 1] = 0; /* two, for a block of variables */
    return w;
}

inline int64_t wr_os_run(const wr_str *command, const wr_str *cwd, const wr_str *env, const wr_str *input, int64_t flags,
                         double timeout) {
    wr_flush();
    wo_take(&wo_texts[0]);
    wo_take(&wo_texts[1]);
    wchar_t *folder = cwd->len ? wr_wide(cwd) : NULL;
    if (cwd->len && !(folder && wr_is_dir(folder))) {
        free(folder);
        return WO_NO_FOLDER + 2;
    }
    wo_buf line = {0};
    const char *end = command->data + command->len;
    for (const char *p = command->data; p <= end;) {
        size_t n = strlen(p);
        /* `cmd /c` takes the rest of the line as it is. */
        bool shell = (flags & 256) && p != command->data;
        if (!(shell ? (wo_add(&line, " ", 1) && wo_add(&line, p, n)) : wo_quote(&line, p, n))) wr_oom();
        p += n + 1;
    }
    wchar_t *text = wo_wide(line.data, line.len), *vars = flags & WO_ENV ? wo_wide(env->data, (size_t)env->len) : NULL;
    free(line.data);

    STARTUPINFOW start = {.cb = sizeof start, .dwFlags = STARTF_USESTDHANDLES};
    wo_pipe pipes[3] = {{.out = input->data, .left = (size_t)input->len}, {.in = &wo_texts[0]}, {.in = &wo_texts[1]}};
    bool ok = true;
    if (flags & WO_INPUT) ok = wo_open_pipe(&pipes[0], &start.hStdInput, true);
    else start.hStdInput = flags & WO_NO_INPUT ? wo_nothing() : wo_inherit(0);
    if (flags & WO_OUT) ok = ok && wo_open_pipe(&pipes[1], &start.hStdOutput, false);
    else start.hStdOutput = flags & WO_NO_OUT ? wo_nothing() : wo_inherit(1);
    if (flags & WO_ERR) ok = ok && wo_open_pipe(&pipes[2], &start.hStdError, false);
    else if (flags & WO_JOIN) ok = ok && DuplicateHandle(GetCurrentProcess(), start.hStdOutput, GetCurrentProcess(), &start.hStdError, 0, TRUE, DUPLICATE_SAME_ACCESS);
    else start.hStdError = flags & WO_NO_ERR ? wo_nothing() : wo_inherit(2);

    PROCESS_INFORMATION child;
    int64_t result = 0;
    ok = ok && CreateProcessW(NULL, text, NULL, NULL, TRUE, CREATE_UNICODE_ENVIRONMENT, vars, folder, &start, &child);
    if (!ok) {
        wr_file_failed();
        result = WO_NOT_STARTED + wr_file_errno;
    }
    free(text);
    free(vars);
    free(folder);
    CloseHandle(start.hStdInput);
    CloseHandle(start.hStdOutput);
    CloseHandle(start.hStdError);
    for (int i = 0; i < 3; i++) {
        if (!pipes[i].pipe) continue;
        if (ok) pipes[i].thread = CreateThread(NULL, 0, wo_pump, &pipes[i], 0, NULL);
        if (!pipes[i].thread) CloseHandle(pipes[i].pipe);
    }
    if (ok) {
        DWORD code = 0;
        if (WaitForSingleObject(child.hProcess, timeout > 0 && timeout < 4e6 ? (DWORD)(timeout * 1000 + 0.999) : INFINITE) == WAIT_TIMEOUT) {
            TerminateProcess(child.hProcess, 1);
            WaitForSingleObject(child.hProcess, INFINITE);
            result = WO_TIMEOUT;
        } else {
            GetExitCodeProcess(child.hProcess, &code);
            result = code;
        }
        CloseHandle(child.hProcess);
        CloseHandle(child.hThread);
        for (int i = 0; i < 3; i++) {
            if (!pipes[i].thread) continue;
            /* A program that the child left behind may hold the pipe open for ever. */
            if (WaitForSingleObject(pipes[i].thread, result == WO_TIMEOUT ? 1000 : INFINITE) == WAIT_TIMEOUT) {
                CancelSynchronousIo(pipes[i].thread);
                WaitForSingleObject(pipes[i].thread, INFINITE);
            }
            CloseHandle(pipes[i].thread);
        }
    }
    return result;
}

#else
/* ------------------------------------------------------------------------------------ POSIX */

#include <sys/ioctl.h>
#include <sys/utsname.h>
#include <sys/wait.h>

extern char **environ;

inline wr_str *wr_os_uname(int64_t part) {
    struct utsname u;
    if (uname(&u) != 0) return wr_empty;
    const char *parts[] = {u.sysname, u.nodename, u.release, u.version, u.machine};
    return wr_str_from_cstr(parts[part]);
}

static bool wo_done(int result) { return result == 0 || wr_file_failed(); }
static bool wo_stat(const wr_str *path, bool follow, struct stat *s) {
    return (wr_path_ok(path) && (follow ? stat : lstat)(path->data, s) == 0) || wr_file_failed();
}
inline int64_t wr_os_kind(const wr_str *path, bool follow) {
    struct stat s;
    if (!wo_stat(path, follow, &s)) return 0;
    return S_ISREG(s.st_mode) ? 1 : S_ISDIR(s.st_mode) ? 2 : S_ISLNK(s.st_mode) ? 3 : 4;
}
/* tv_nsec counts forward, also before 1970. */
static char *wo_time_text(char text[48], struct timespec t) {
    bool minus = t.tv_sec < 0 && t.tv_nsec > 0;
    snprintf(text, 48, "%s%lld.%09ld", minus ? "-" : "", (long long)(minus ? -(t.tv_sec + 1) : t.tv_sec), minus ? 1000000000 - t.tv_nsec : t.tv_nsec);
    return text;
}
inline wr_str *wr_os_stat(const wr_str *path, bool follow) {
    struct stat s;
    if (!wo_stat(path, follow, &s)) return wr_empty;
#if defined(__APPLE__)
    struct timespec a = s.st_atimespec, m = s.st_mtimespec, c = s.st_ctimespec;
#else
    struct timespec a = s.st_atim, m = s.st_mtim, c = s.st_ctim;
#endif
    char text[320], at[48], mt[48], ct[48];
    snprintf(text, sizeof text, "%d %lld %lld %lld %lld %lld %lld %s %s %s", (int)s.st_mode, (long long)s.st_ino, (long long)s.st_dev,
             (long long)s.st_nlink, (long long)s.st_uid, (long long)s.st_gid, (long long)s.st_size, wo_time_text(at, a),
             wo_time_text(mt, m), wo_time_text(ct, c));
    return wr_str_from_cstr(text);
}

inline wr_str *wr_os_cwd(void) {
    char *p = getcwd(NULL, 0);
    if (!p) return wr_file_failed(), wr_empty;
    wr_str *s = wr_str_from_cstr(p);
    free(p);
    return s;
}
inline bool wr_os_chdir(const wr_str *path) { return wo_done(wr_path_ok(path) ? chdir(path->data) : -1); }
inline bool wr_os_rmdir(const wr_str *path) { return wo_done(wr_path_ok(path) ? rmdir(path->data) : -1); }
inline bool wr_os_mkdir(const wr_str *path, int64_t mode) {
    return wo_done(wr_path_ok(path) ? mkdir(path->data, (mode_t)mode) : -1);
}
inline bool wr_os_rename(const wr_str *from, const wr_str *to, bool replace) {
    (void)replace; /* always, on this kind of system */
    return wo_done(wr_path_ok(from) && wr_path_ok(to) ? rename(from->data, to->data) : -1);
}
inline bool wr_os_copy(const wr_str *from, const wr_str *to) {
    if (!wr_path_ok(from) || !wr_path_ok(to)) return wr_file_failed();
    int in = open(from->data, O_RDONLY | O_CLOEXEC);
    if (in < 0) return wr_file_failed();
    char *part = (char *)malloc(1 << 17);
    if (!part) wr_oom();
    /* A folder can be opened but not read: notice that before the other file loses its contents. */
    ssize_t n;
    while ((n = read(in, part, 1 << 17)) < 0 && errno == EINTR) {}
    int out = n < 0 ? -1 : open(to->data, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0666);
    bool ok = out >= 0 || wr_file_failed();
    while (ok && n > 0) {
        ok = wr_sys_write(out, part, (wr_len)n) || wr_file_failed();
        while (ok && (n = read(in, part, 1 << 17)) < 0) ok = errno == EINTR || wr_file_failed();
    }
    free(part);
    close(in);
    if (out >= 0 && close(out) != 0 && ok) ok = wr_file_failed();
    return ok;
}
inline bool wr_os_chmod(const wr_str *path, int64_t mode) {
    return wo_done(wr_path_ok(path) ? chmod(path->data, (mode_t)mode) : -1);
}
static struct timespec wo_timespec(double t) {
    double whole = floor(t);
    return (struct timespec){.tv_sec = (time_t)whole, .tv_nsec = (long)((t - whole) * 1e9)};
}
inline bool wr_os_utime(const wr_str *path, double access, double change) {
    struct timespec t[2] = {wo_timespec(access), wo_timespec(change)};
    return wo_done(wr_path_ok(path) ? utimensat(AT_FDCWD, path->data, t, 0) : -1);
}
inline bool wr_os_symlink(const wr_str *target, const wr_str *link, bool folder) {
    (void)folder;
    return wo_done(wr_path_ok(target) && wr_path_ok(link) ? symlink(target->data, link->data) : -1);
}
inline wr_str *wr_os_readlink(const wr_str *path) {
    char text[4096];
    ssize_t n = wr_path_ok(path) ? readlink(path->data, text, sizeof text) : -1;
    return n >= 0 ? wr_str_from_bytes(text, (wr_len)n) : (wr_file_failed(), wr_empty);
}
inline wr_str *wr_os_realpath(const wr_str *path) {
    char *p = wr_path_ok(path) ? realpath(path->data, NULL) : NULL;
    if (!p) return wr_file_failed(), wr_empty;
    wr_str *s = wr_str_from_cstr(p);
    free(p);
    return s;
}
inline bool wr_os_access(const wr_str *path, int64_t mode) { return wo_done(wr_path_ok(path) ? access(path->data, (int)mode) : -1); }
inline bool wr_os_create(const wr_str *path) {
    int fd = wr_path_ok(path) ? open(path->data, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0600) : -1;
    return fd >= 0 ? close(fd) == 0 : wr_file_failed();
}

inline wr_str *wr_os_environ(void) {
    wo_buf b = {0};
    for (char **p = environ; p && *p; p++)
        if (!((!b.len || wo_add(&b, "", 1)) && wo_add(&b, *p, strlen(*p)))) wr_oom();
    return wo_take(&b);
}
inline bool wr_os_setenv(const wr_str *name, const wr_str *value) {
    return wo_done(wr_path_ok(name) && wr_path_ok(value) ? setenv(name->data, value->data, 1) : -1);
}
inline bool wr_os_unsetenv(const wr_str *name) { return wo_done(wr_path_ok(name) ? unsetenv(name->data) : -1); }

inline int64_t wr_os_terminal(void) {
    struct winsize w;
    return ioctl(1, TIOCGWINSZ, &w) == 0 && w.ws_col ? (int64_t)w.ws_col << 16 | w.ws_row : 0;
}
inline int64_t wr_os_pid(void) { return getpid(); }
inline int64_t wr_os_cpus(void) {
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    return n > 0 ? n : 1;
}

/* Texts with a NUL between them as a list that ends with NULL. */
static char **wo_list(const wr_str *s) {
    size_t n = 1;
    for (wr_len i = 0; i < s->len; i++) n += !s->data[i];
    char **list = (char **)malloc((n + 1) * sizeof *list), *p = s->data;
    if (!list) wr_oom();
    for (size_t i = 0; i < n; i++, p += strlen(p) + 1) list[i] = p;
    list[n] = NULL;
    return list;
}

/* In the child, after fork: only system calls. */
_Noreturn static void wo_exec(char **args, char **env, const char *cwd, int fds[3], int report) {
    int problem[2] = {0, 0};
    signal(SIGPIPE, SIG_DFL);
    /* First out of the way of 0, 1 and 2, then to their places. */
    for (int i = 0; i < 3; i++)
        if (fds[i] >= 0 && fds[i] < 3 && fds[i] != i) fds[i] = fcntl(fds[i], F_DUPFD, 3);
    for (int i = 0; i < 3; i++)
        if (fds[i] >= 0) {
            if (fds[i] == i) fcntl(i, F_SETFD, 0);
            else dup2(fds[i], i);
        }
    if (*cwd && chdir(cwd) != 0) {
        problem[1] = 1;
    } else {
        environ = env;
        execvp(args[0], args);
    }
    problem[0] = errno;
    while (write(report, problem, sizeof problem) < 0 && errno == EINTR) {}
    _exit(127);
}

static void wo_close(int *fd) {
    if (*fd >= 0) close(*fd);
    *fd = -1;
}
static bool wo_pipe(int fds[2]) {
    fds[0] = fds[1] = -1;
    if (pipe(fds) != 0) return false;
    fcntl(fds[0], F_SETFD, FD_CLOEXEC);
    fcntl(fds[1], F_SETFD, FD_CLOEXEC);
    return true;
}

inline int64_t wr_os_run(const wr_str *command, const wr_str *cwd, const wr_str *env, const wr_str *input, int64_t flags,
                         double timeout) {
    wr_flush();
    wo_take(&wo_texts[0]);
    wo_take(&wo_texts[1]);
    if (!wr_path_ok(cwd)) return WO_NO_FOLDER + 2;
    int in[2] = {-1, -1}, out[2] = {-1, -1}, err[2] = {-1, -1}, report[2] = {-1, -1}, null = -1;
    bool ok = wo_pipe(report);
    if (flags & WO_INPUT) ok = ok && wo_pipe(in);
    if (flags & WO_OUT) ok = ok && wo_pipe(out);
    if (flags & WO_ERR) ok = ok && wo_pipe(err);
    if (flags & (WO_NO_INPUT | WO_NO_OUT | WO_NO_ERR)) ok = ok && (null = open("/dev/null", O_RDWR | O_CLOEXEC)) >= 0;
    char **args = wo_list(command), **vars = flags & WO_ENV ? wo_list(env) : NULL;
    if (vars && !env->len) vars[0] = NULL;
    pid_t pid = ok ? fork() : -1;
    if (pid == 0) {
        int fds[3] = {flags & WO_INPUT ? in[0] : flags & WO_NO_INPUT ? null : -1, flags & WO_OUT ? out[1] : flags & WO_NO_OUT ? null : -1, -1};
        fds[2] = flags & WO_ERR ? err[1] : flags & WO_NO_ERR ? null : flags & WO_JOIN ? (fds[1] >= 0 ? fds[1] : 1) : -1;
        wo_exec(args, vars ? vars : environ, cwd->data, fds, report[1]);
    }
    if (pid < 0) wr_file_failed();
    free(args);
    free(vars);
    wo_close(&in[0]);
    wo_close(&out[1]);
    wo_close(&err[1]);
    wo_close(&report[1]);
    wo_close(&null);

    int problem[2] = {0, 0}, status = 0;
    int64_t result = 0;
    if (pid < 0) {
        result = WO_NOT_STARTED + wr_file_errno;
    } else {
        ssize_t n;
        while ((n = read(report[0], problem, sizeof problem)) < 0 && errno == EINTR) {}
        if (n == (ssize_t)sizeof problem) {
            errno = problem[0];
            wr_file_failed();
            result = (problem[1] ? WO_NO_FOLDER : WO_NOT_STARTED) + wr_file_errno;
        }
    }
    wo_close(&report[0]);

    if (!result) {
        /* The child may end without having read everything. */
        struct sigaction ignore = {.sa_handler = SIG_IGN}, before;
        sigaction(SIGPIPE, &ignore, &before);
        size_t sent = 0;
        if (in[1] >= 0) fcntl(in[1], F_SETFL, fcntl(in[1], F_GETFL, 0) | O_NONBLOCK);
        double end = timeout > 0 ? wr_time_mono() + timeout : 0;
        bool alive = true;
        while (in[1] >= 0 || out[0] >= 0 || err[0] >= 0 || alive) {
            if (in[1] >= 0 && sent == (size_t)input->len) {
                wo_close(&in[1]);
                continue;
            }
            bool piped = in[1] >= 0 || out[0] >= 0 || err[0] >= 0;
            if (!piped && end == 0) {
                while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {}
                alive = false;
                break;
            }
            double left = end == 0 ? 3600 : end - wr_time_mono();
            if (left <= 0) {
                result = WO_TIMEOUT;
                break;
            }
            if (!piped) { /* poll cannot wait for the end of a process */
                pid_t p = waitpid(pid, &status, WNOHANG);
                if (p == pid || (p < 0 && errno != EINTR)) {
                    alive = false;
                    break;
                }
                poll(NULL, 0, left < 0.005 ? (int)(left * 1000) + 1 : 5);
                continue;
            }
            struct pollfd fds[3] = {
                {.fd = in[1], .events = POLLOUT}, {.fd = out[0], .events = POLLIN}, {.fd = err[0], .events = POLLIN}};
            if (poll(fds, 3, left > 1000 ? 1000000 : (int)(left * 1000) + 1) < 0) continue;
            if (fds[0].revents) {
                ssize_t n = write(in[1], input->data + sent, (size_t)input->len - sent);
                if (n > 0) sent += (size_t)n;
                else if (n < 0 && errno != EAGAIN && errno != EINTR) wo_close(&in[1]);
            }
            for (int i = 0; i < 2; i++) {
                if (!fds[i + 1].revents) continue;
                int *fd = i ? &err[0] : &out[0];
                char part[16384];
                ssize_t n = read(*fd, part, sizeof part);
                if (n > 0) {
                    if (!wo_add(&wo_texts[i], part, (size_t)n)) wr_oom();
                } else if (n == 0 || (errno != EAGAIN && errno != EINTR)) {
                    wo_close(fd);
                }
            }
        }
        if (result == WO_TIMEOUT) {
            kill(pid, SIGKILL);
            while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {}
        } else {
            result = WIFSIGNALED(status) ? -WTERMSIG(status) : WEXITSTATUS(status);
        }
        sigaction(SIGPIPE, &before, NULL);
    } else if (pid > 0) {
        while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {}
    }
    wo_close(&in[1]);
    wo_close(&out[0]);
    wo_close(&err[0]);
    return result;
}

#endif
