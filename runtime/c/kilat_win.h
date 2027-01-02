/* The functions of libc for Windows, made of functions of kernel32.dll, and how a program starts there. What has
 * nothing to do with the system is in kilat_libc.h.
 *
 * The C compiler makes code for Linux here, and the built-in linker puts a Windows program around it. Machine code does
 * not know on which system it runs, only calls of Windows follow other rules, and WINAPI says so at each of them. In
 * this way one C compiler makes the runtimes for both systems, without MinGW and without the SDK of Microsoft, and the
 * code generator makes the same code for both. The headers of Windows are in the folder `windows`.
 *
 * kernel32.dll is in every process anyway. So a program starts as quickly as Windows can start one.
 *
 * What the linker (crates/wear-backend-native/src/stub/pe.rs) finds here by name:
 *
 *   wrk_import_names  what the loader of Windows has to find: the name of a library, the names of its functions, an
 *                     empty text, and then the same for the next library
 *   wrk_import_table  where it writes the addresses, in the same order, with a null pointer after each library
 *   _start            where Windows starts the program
 *
 * The options -mno-red-zone and -fstack-clash-protection are needed: Windows writes below the stack pointer when it
 * likes to, and a stack grows only when its pages are used one after another.
 *
 * Included before wear_rt.c. run.py also runs the tests of wear_rt.c with it.
 */
#ifndef WEAR_KILAT_WIN_H
#define WEAR_KILAT_WIN_H

#include <emmintrin.h>
#include <errno.h>
#include <math.h>
#include <shellapi.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <windows.h>

/* wear_rt.c has an fmod of its own. */
#define WR_TEST_FMOD 1

/* -------------------------------------------------- functions of Windows */

/* Only functions that are used: the loader looks for each of them at every start. */
#define WRK_KERNEL32(X) \
    X(AddVectoredExceptionHandler) X(CancelSynchronousIo) X(CloseHandle) X(CopyFileW) X(CreateDirectoryW) \
    X(CreateFileW) X(CreatePipe) X(CreateProcessW) X(CreateSymbolicLinkW) X(CreateThread) X(DeleteFileW) \
    X(DeviceIoControl) X(DuplicateHandle) X(ExitProcess) X(FindClose) X(FindFirstFileW) X(FindNextFileW) \
    X(FreeEnvironmentStringsW) X(GetCommandLineW) X(GetComputerNameExW) X(GetConsoleMode) \
    X(GetConsoleScreenBufferInfo) X(GetCurrentDirectoryW) X(GetCurrentProcess) X(GetCurrentProcessId) \
    X(GetEnvironmentStringsW) X(GetEnvironmentVariableW) X(GetExitCodeProcess) X(GetFileAttributesW) \
    X(GetFileInformationByHandle) X(GetFileSizeEx) X(GetFinalPathNameByHandleW) X(GetLastError) \
    X(GetModuleHandleW) X(GetNativeSystemInfo) X(GetProcAddress) X(GetProcessTimes) X(GetStdHandle) \
    X(GetSystemTimeAsFileTime) X(LoadLibraryExA) X(MoveFileExW) X(MultiByteToWideChar) X(QueryPerformanceCounter) \
    X(QueryPerformanceFrequency) X(ReadConsoleW) X(ReadFile) X(RemoveDirectoryW) X(SetCurrentDirectoryW) \
    X(SetEnvironmentVariableW) X(SetFileAttributesW) X(SetFileTime) X(SetHandleInformation) X(SetLastError) \
    X(SetThreadStackGuarantee) X(Sleep) X(TerminateProcess) X(VirtualAlloc) X(VirtualFree) X(VirtualQuery) \
    X(WaitForSingleObject) X(WideCharToMultiByte) X(WriteConsoleW) X(WriteFile)

/* The 0 at the end of the text is the empty text after the last function. */
#define WRK_NAME(name) #name "\0"
const char wrk_import_names[] __attribute__((used)) = "kernel32.dll\0" WRK_KERNEL32(WRK_NAME);

/* The table is not all zero, or it would have no place in the file, and the loader wants to read one. */
#define WRK_PLACE(name) "__imp_" #name ":\n\t.quad 1\n"
__asm__(".section .data.wrk_import_table, \"aw\", @progbits\n.balign 8\n"
        ".globl wrk_import_table\n.type wrk_import_table, @object\nwrk_import_table:\n"
        WRK_KERNEL32(WRK_PLACE) "\t.quad 0\n"
        ".size wrk_import_table, . - wrk_import_table\n.text\n");

/* A function under its name that jumps to the real one. */
#define WRK_JUMP(name) \
    ".section .text." #name ", \"ax\", @progbits\n.type " #name ", @function\n" \
    #name ":\n\tjmp *__imp_" #name "(%rip)\n.size " #name ", . - " #name "\n"
__asm__(WRK_KERNEL32(WRK_JUMP) ".text\n");

/* A function of a library that few programs need, NULL: there is none. */
static FARPROC wrk_find(const char *library, const char *name) {
    HMODULE m = LoadLibraryA(library);
    return m ? GetProcAddress(m, name) : NULL;
}

/* ---------------------------------------------------------------- memory */

/* Addresses cost nothing, so a region gets many more than it uses, and can grow without being copied. */
#define WRK_ROOM 16

static void *wrk_map(size_t size) {
    void *p = VirtualAlloc(NULL, size * WRK_ROOM, MEM_RESERVE, PAGE_READWRITE);
    if (!p) return VirtualAlloc(NULL, size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (VirtualAlloc(p, size, MEM_COMMIT, PAGE_READWRITE)) return p;
    VirtualFree(p, 0, MEM_RELEASE);
    return NULL;
}
static void wrk_unmap(void *p, size_t size) {
    (void)size;
    VirtualFree(p, 0, MEM_RELEASE);
}
static void *wrk_grow(void *p, size_t size, size_t to) {
    char *end = (char *)p + size;
    MEMORY_BASIC_INFORMATION more;
    /* What lies behind a region that is full can be the next region. */
    if (VirtualQuery(end, &more, sizeof more) && more.State == MEM_RESERVE && more.AllocationBase == p
        && more.RegionSize >= to - size)
        return VirtualAlloc(end, to - size, MEM_COMMIT, PAGE_READWRITE) ? p : NULL;
    void *q = wrk_map(to);
    if (!q) return NULL;
    memcpy(q, p, size);
    wrk_unmap(p, size);
    return q;
}

/* _host_native.c collects what other programs write in threads of their own. From the first one on the heap has a
 * lock; before that, nobody pays for it. */
static bool wrk_threads;
static int wrk_lock;
static __attribute__((unused)) HANDLE wrk_create_thread(SECURITY_ATTRIBUTES *s, SIZE_T stack, LPTHREAD_START_ROUTINE run,
                                                        LPVOID arg, DWORD flags, LPDWORD id) {
    wrk_threads = true;
    return CreateThread(s, stack, run, arg, flags, id);
}
#define CreateThread wrk_create_thread

static __attribute__((noinline)) void wrk_take_lock(void) {
    while (__atomic_exchange_n(&wrk_lock, 1, __ATOMIC_ACQUIRE)) Sleep(0);
}
#define WRK_LOCK do { if (__builtin_expect(wrk_threads, 0)) wrk_take_lock(); } while (0)
#define WRK_UNLOCK __atomic_store_n(&wrk_lock, 0, __ATOMIC_RELEASE)

#define WRK_LONG int /* `long` of Windows */

#include "kilat_libc.h"

int errno;

/* ----------------------------------------------------------------- texts */

size_t wcslen(const wchar_t *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}
int wcsncmp(const wchar_t *a, const wchar_t *b, size_t n) {
    for (; n && *a == *b; a++, b++, n--)
        if (!*a) return 0;
    return n ? *a - *b : 0;
}

/* -------------------------------------------- the process and its world */

WRK_INLINE bool wrk_is_blank(wchar_t c) { return c == ' ' || c == '\t'; }

/* Takes the command line apart as the function of shell32.dll does. Loading that library takes longer than everything
 * else at the start of a program. The result is one block for LocalFree. */
LPWSTR *WINAPI CommandLineToArgvW(LPCWSTR line, int *count) {
    size_t n = wcslen(line), most = n / 2 + 2; /* an argument takes two characters: one of its own and a blank */
    wchar_t **args = (wchar_t **)malloc(most * sizeof(wchar_t *) + (n + 1) * sizeof(wchar_t));
    if (!args) return NULL;
    wchar_t *to = (wchar_t *)(void *)(args + most);
    int k = 0;
    args[k++] = to;
    /* The first one is the path of the program, which has no quotes in it. */
    bool quoted = *line == '"';
    for (line += quoted; *line && (quoted ? *line != '"' : !wrk_is_blank(*line)); line++) *to++ = *line;
    if (*line) line++;
    *to++ = 0;
    for (;;) {
        while (wrk_is_blank(*line)) line++;
        if (!*line) break;
        args[k++] = to;
        int quotes = 0; /* 1: between quotes, where blanks belong to the argument */
        while (*line && (quotes || !wrk_is_blank(*line))) {
            size_t slashes = 0;
            for (; *line == '\\'; line++) slashes++;
            bool quote = *line == '"', plain = quote && slashes & 1;
            /* Only in front of a quote do two of them stand for one, and a single one makes it a character. */
            for (size_t i = quote ? slashes / 2 : slashes; i; i--) *to++ = '\\';
            if (plain) *to++ = *line++;
            else if (!quote && *line && (quotes || !wrk_is_blank(*line))) *to++ = *line++;
            if (!quote) continue;
            /* Of three quotes in a row, one is a character. */
            if (!plain) quotes++, line++;
            for (; *line == '"'; line++) {
                if (++quotes < 3) continue;
                *to++ = '"';
                quotes = 0;
            }
            if (quotes == 2) quotes = 0;
        }
        *to++ = 0;
    }
    args[k] = NULL;
    *count = k;
    return args;
}
HLOCAL WINAPI LocalFree(HLOCAL p) {
    free(p);
    return NULL;
}

/* Random bytes: from the small library that Windows has for this, or from advapi32.dll on older ones. */
BOOLEAN NTAPI SystemFunction036(PVOID data, ULONG n) {
    typedef BOOLEAN (WINAPI *random_fn)(PVOID, SIZE_T);
    static random_fn f;
    if (!f) f = (random_fn)(void *)wrk_find("bcryptprimitives.dll", "ProcessPrng");
    if (!f) f = (random_fn)(void *)wrk_find("advapi32.dll", "SystemFunction036");
    return f && f(data, n);
}

clock_t clock(void) {
    FILETIME start, end, kernel, user;
    if (!GetProcessTimes(GetCurrentProcess(), &start, &end, &kernel, &user)) return -1;
    return (clock_t)(((uint64_t)kernel.dwHighDateTime << 32 | kernel.dwLowDateTime)
                     + ((uint64_t)user.dwHighDateTime << 32 | user.dwLowDateTime));
}

void _exit(int code) { ExitProcess((UINT)code); }

/* ----------------------------------------------------------------- start */

int main(int argc, char **argv);
/* wr_rt_init asks Windows for the arguments. */
__attribute__((used)) _Noreturn void WINAPI _start(void) { exit(main(0, NULL)); }

#endif /* WEAR_KILAT_WIN_H */
