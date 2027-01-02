/* The part of the Windows API that the runtime uses, in place of the headers of the SDK.
 *
 * The built-in code generator compiles the runtime for Windows with the headers in this folder (see kilat_win.h). The
 * C compiler makes code for Linux then, and only what is marked with WINAPI follows the rules of Windows. So `long` has
 * 64 bits here, but 32 in Windows: DWORD and LONG are made of `int`. wchar_t has 16 bits by an option.
 *
 * Names and numbers are those of the documentation. The C backend does not use this folder.
 */
#ifndef WEAR_WINDOWS_H
#define WEAR_WINDOWS_H

#include <stddef.h>

#define __declspec(x)
#define WINAPI __attribute__((ms_abi))
#define NTAPI WINAPI
#define CALLBACK WINAPI

typedef int BOOL, INT, LONG;
typedef unsigned DWORD, UINT, ULONG;
typedef short SHORT;
typedef unsigned short WORD, USHORT, ATOM;
typedef unsigned char BYTE, BOOLEAN;
typedef char CHAR;
typedef wchar_t WCHAR;
typedef long long LONGLONG, LONG_PTR, INT_PTR, LPARAM, LRESULT;
typedef unsigned long long ULONGLONG, ULONG_PTR, DWORD_PTR, UINT_PTR, SIZE_T, WPARAM;
#define VOID void
typedef void *PVOID, *LPVOID, *HANDLE, *HLOCAL;
typedef HANDLE HMODULE, HINSTANCE, HWND, HDC, HMENU, HICON, HCURSOR, HBRUSH;
typedef const void *LPCVOID;
typedef char *LPSTR;
typedef const char *LPCSTR;
typedef wchar_t *LPWSTR;
typedef const wchar_t *LPCWSTR;
typedef BYTE *LPBYTE;
typedef DWORD *LPDWORD;
typedef BOOL *LPBOOL;
typedef INT_PTR (WINAPI *FARPROC)(void);

#define FALSE 0
#define TRUE 1
#define LOWORD(x) ((WORD)((x) & 0xFFFF))
#define HIWORD(x) ((WORD)((x) >> 16 & 0xFFFF))
#define MAKEWORD(low, high) ((WORD)((low) | (high) << 8))

/* Everybody relies on the layout of these structures: the system reads and writes them. */
#define WRK_SIZE(type, bytes) _Static_assert(sizeof(type) == (bytes), "layout of " #type)

/* ---------------------------------------------------------------- errors */

#define ERROR_FILE_NOT_FOUND 2
#define ERROR_PATH_NOT_FOUND 3
#define ERROR_TOO_MANY_OPEN_FILES 4
#define ERROR_ACCESS_DENIED 5
#define ERROR_NOT_ENOUGH_MEMORY 8
#define ERROR_OUTOFMEMORY 14
#define ERROR_INVALID_DRIVE 15
#define ERROR_NOT_SAME_DEVICE 17
#define ERROR_WRITE_PROTECT 19
#define ERROR_SHARING_VIOLATION 32
#define ERROR_LOCK_VIOLATION 33
#define ERROR_HANDLE_DISK_FULL 39
#define ERROR_BAD_NETPATH 53
#define ERROR_FILE_EXISTS 80
#define ERROR_INVALID_PARAMETER 87
#define ERROR_BROKEN_PIPE 109
#define ERROR_DISK_FULL 112
#define ERROR_INVALID_NAME 123
#define ERROR_DIR_NOT_EMPTY 145
#define ERROR_BAD_PATHNAME 161
#define ERROR_ALREADY_EXISTS 183
#define ERROR_ENVVAR_NOT_FOUND 203
#define ERROR_FILENAME_EXCED_RANGE 206
#define ERROR_NO_DATA 232
#define ERROR_DIRECTORY 267
#define ERROR_PRIVILEGE_NOT_HELD 1314
DWORD WINAPI GetLastError(void);
void WINAPI SetLastError(DWORD code);

typedef struct EXCEPTION_RECORD {
    DWORD ExceptionCode, ExceptionFlags;
    struct EXCEPTION_RECORD *ExceptionRecord;
    PVOID ExceptionAddress;
    DWORD NumberParameters;
    ULONG_PTR ExceptionInformation[15];
} EXCEPTION_RECORD;
WRK_SIZE(EXCEPTION_RECORD, 152);
typedef struct { EXCEPTION_RECORD *ExceptionRecord; PVOID ContextRecord; } EXCEPTION_POINTERS;
typedef LONG (WINAPI *PVECTORED_EXCEPTION_HANDLER)(EXCEPTION_POINTERS *);
#define EXCEPTION_STACK_OVERFLOW 0xC00000FDu
#define EXCEPTION_CONTINUE_SEARCH 0
PVOID WINAPI AddVectoredExceptionHandler(ULONG first, PVECTORED_EXCEPTION_HANDLER handler);

/* ------------------------------------------------------ memory, libraries */

typedef struct {
    PVOID BaseAddress, AllocationBase;
    DWORD AllocationProtect;
    WORD PartitionId;
    SIZE_T RegionSize;
    DWORD State, Protect, Type;
} MEMORY_BASIC_INFORMATION;
WRK_SIZE(MEMORY_BASIC_INFORMATION, 48);
#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define MEM_RELEASE 0x8000
#define PAGE_READWRITE 4
LPVOID WINAPI VirtualAlloc(LPVOID at, SIZE_T size, DWORD how, DWORD access);
BOOL WINAPI VirtualFree(LPVOID at, SIZE_T size, DWORD how);
SIZE_T WINAPI VirtualQuery(LPCVOID at, MEMORY_BASIC_INFORMATION *info, SIZE_T size);
HLOCAL WINAPI LocalFree(HLOCAL p);

#define LOAD_LIBRARY_SEARCH_SYSTEM32 0x800
HMODULE WINAPI LoadLibraryExA(LPCSTR name, HANDLE none, DWORD flags);
HMODULE WINAPI GetModuleHandleW(LPCWSTR name);
FARPROC WINAPI GetProcAddress(HMODULE library, LPCSTR name);
/* Only libraries of Windows are loaded. Nobody can put others into the folder of the program for that. */
#define LoadLibraryA(name) LoadLibraryExA(name, NULL, LOAD_LIBRARY_SEARCH_SYSTEM32)

/* ----------------------------------------------------------- texts, times */

#define CP_UTF8 65001
int WINAPI MultiByteToWideChar(UINT page, DWORD flags, LPCSTR from, int n, LPWSTR to, int room);
int WINAPI WideCharToMultiByte(UINT page, DWORD flags, LPCWSTR from, int n, LPSTR to, int room, LPCSTR other,
                               LPBOOL used);

typedef struct { DWORD dwLowDateTime, dwHighDateTime; } FILETIME;
typedef union { struct { DWORD LowPart; LONG HighPart; } u; LONGLONG QuadPart; } LARGE_INTEGER;
void WINAPI GetSystemTimeAsFileTime(FILETIME *t);
BOOL WINAPI QueryPerformanceCounter(LARGE_INTEGER *n);
BOOL WINAPI QueryPerformanceFrequency(LARGE_INTEGER *n);
void WINAPI Sleep(DWORD ms);

/* ----------------------------------------------------- files, the console */

typedef struct { DWORD nLength; LPVOID lpSecurityDescriptor; BOOL bInheritHandle; } SECURITY_ATTRIBUTES;
WRK_SIZE(SECURITY_ATTRIBUTES, 24);
typedef struct {
    DWORD dwFileAttributes;
    FILETIME ftCreationTime, ftLastAccessTime, ftLastWriteTime;
    DWORD nFileSizeHigh, nFileSizeLow, dwReserved0, dwReserved1;
    WCHAR cFileName[260], cAlternateFileName[14];
} WIN32_FIND_DATAW;
WRK_SIZE(WIN32_FIND_DATAW, 592);
typedef struct {
    DWORD dwFileAttributes;
    FILETIME ftCreationTime, ftLastAccessTime, ftLastWriteTime;
    DWORD dwVolumeSerialNumber, nFileSizeHigh, nFileSizeLow, nNumberOfLinks, nFileIndexHigh, nFileIndexLow;
} BY_HANDLE_FILE_INFORMATION;
WRK_SIZE(BY_HANDLE_FILE_INFORMATION, 52);
typedef struct { DWORD FileAttributes, ReparseTag; } FILE_ATTRIBUTE_TAG_INFO;

#define INVALID_HANDLE_VALUE ((HANDLE)(LONG_PTR)-1)
#define STD_INPUT_HANDLE ((DWORD)-10)
#define STD_OUTPUT_HANDLE ((DWORD)-11)
#define STD_ERROR_HANDLE ((DWORD)-12)
#define GENERIC_READ 0x80000000u
#define GENERIC_WRITE 0x40000000u
#define FILE_APPEND_DATA 4
#define FILE_READ_ATTRIBUTES 0x80
#define FILE_WRITE_ATTRIBUTES 0x100
#define FILE_SHARE_READ 1
#define FILE_SHARE_WRITE 2
#define FILE_SHARE_DELETE 4
#define CREATE_NEW 1
#define CREATE_ALWAYS 2
#define OPEN_EXISTING 3
#define OPEN_ALWAYS 4
#define FILE_FLAG_OPEN_REPARSE_POINT 0x00200000
#define FILE_FLAG_BACKUP_SEMANTICS 0x02000000
#define FILE_ATTRIBUTE_READONLY 1
#define FILE_ATTRIBUTE_DIRECTORY 0x10
#define FILE_ATTRIBUTE_NORMAL 0x80
#define FILE_ATTRIBUTE_REPARSE_POINT 0x400
#define INVALID_FILE_ATTRIBUTES ((DWORD)-1)
#define IO_REPARSE_TAG_MOUNT_POINT 0xA0000003
#define IO_REPARSE_TAG_SYMLINK 0xA000000C
#define MOVEFILE_REPLACE_EXISTING 1
HANDLE WINAPI GetStdHandle(DWORD which);
HANDLE WINAPI CreateFileW(LPCWSTR path, DWORD access, DWORD share, SECURITY_ATTRIBUTES *s, DWORD how, DWORD flags,
                          HANDLE like);
BOOL WINAPI CloseHandle(HANDLE h);
BOOL WINAPI ReadFile(HANDLE h, LPVOID data, DWORD n, LPDWORD done, LPVOID later);
BOOL WINAPI WriteFile(HANDLE h, LPCVOID data, DWORD n, LPDWORD done, LPVOID later);
BOOL WINAPI GetFileSizeEx(HANDLE h, LARGE_INTEGER *size);
BOOL WINAPI GetFileInformationByHandle(HANDLE h, BY_HANDLE_FILE_INFORMATION *info);
#define FileAttributeTagInfo 9
BOOL WINAPI GetFileInformationByHandleEx(HANDLE h, int what, LPVOID info, DWORD room);
BOOL WINAPI SetFileTime(HANDLE h, const FILETIME *made, const FILETIME *access, const FILETIME *change);
DWORD WINAPI GetFinalPathNameByHandleW(HANDLE h, LPWSTR path, DWORD room, DWORD flags);
BOOL WINAPI DeviceIoControl(HANDLE h, DWORD what, LPVOID in, DWORD n, LPVOID out, DWORD room, LPDWORD done,
                            LPVOID later);
DWORD WINAPI GetFileAttributesW(LPCWSTR path);
BOOL WINAPI SetFileAttributesW(LPCWSTR path, DWORD attributes);
BOOL WINAPI DeleteFileW(LPCWSTR path);
BOOL WINAPI MoveFileExW(LPCWSTR from, LPCWSTR to, DWORD flags);
BOOL WINAPI CopyFileW(LPCWSTR from, LPCWSTR to, BOOL keep);
BOOLEAN WINAPI CreateSymbolicLinkW(LPCWSTR link, LPCWSTR target, DWORD flags);
BOOL WINAPI CreateDirectoryW(LPCWSTR path, SECURITY_ATTRIBUTES *s);
BOOL WINAPI RemoveDirectoryW(LPCWSTR path);
DWORD WINAPI GetCurrentDirectoryW(DWORD room, LPWSTR path);
BOOL WINAPI SetCurrentDirectoryW(LPCWSTR path);
HANDLE WINAPI FindFirstFileW(LPCWSTR pattern, WIN32_FIND_DATAW *data);
BOOL WINAPI FindNextFileW(HANDLE h, WIN32_FIND_DATAW *data);
BOOL WINAPI FindClose(HANDLE h);

typedef struct { SHORT X, Y; } COORD;
typedef struct { SHORT Left, Top, Right, Bottom; } SMALL_RECT;
typedef struct {
    COORD dwSize, dwCursorPosition;
    WORD wAttributes;
    SMALL_RECT srWindow;
    COORD dwMaximumWindowSize;
} CONSOLE_SCREEN_BUFFER_INFO;
WRK_SIZE(CONSOLE_SCREEN_BUFFER_INFO, 22);
BOOL WINAPI GetConsoleMode(HANDLE h, LPDWORD mode);
BOOL WINAPI GetConsoleScreenBufferInfo(HANDLE h, CONSOLE_SCREEN_BUFFER_INFO *info);
BOOL WINAPI ReadConsoleW(HANDLE h, LPVOID text, DWORD n, LPDWORD done, LPVOID control);
BOOL WINAPI WriteConsoleW(HANDLE h, LPCVOID text, DWORD n, LPDWORD done, LPVOID none);

/* --------------------------------------------- the system, this process */

typedef struct {
    WORD wProcessorArchitecture, wReserved;
    DWORD dwPageSize;
    LPVOID lpMinimumApplicationAddress, lpMaximumApplicationAddress;
    DWORD_PTR dwActiveProcessorMask;
    DWORD dwNumberOfProcessors, dwProcessorType, dwAllocationGranularity;
    WORD wProcessorLevel, wProcessorRevision;
} SYSTEM_INFO;
WRK_SIZE(SYSTEM_INFO, 48);
typedef struct {
    DWORD dwOSVersionInfoSize, dwMajorVersion, dwMinorVersion, dwBuildNumber, dwPlatformId;
    WCHAR szCSDVersion[128];
} OSVERSIONINFOW;
WRK_SIZE(OSVERSIONINFOW, 276);
enum { ComputerNamePhysicalDnsHostname = 5 };
void WINAPI GetNativeSystemInfo(SYSTEM_INFO *info);
BOOL WINAPI GetComputerNameExW(int kind, LPWSTR name, LPDWORD room);

LPWSTR WINAPI GetCommandLineW(void);
LPWSTR WINAPI GetEnvironmentStringsW(void);
BOOL WINAPI FreeEnvironmentStringsW(LPWSTR all);
DWORD WINAPI GetEnvironmentVariableW(LPCWSTR name, LPWSTR value, DWORD room);
BOOL WINAPI SetEnvironmentVariableW(LPCWSTR name, LPCWSTR value);
HANDLE WINAPI GetCurrentProcess(void);
DWORD WINAPI GetCurrentProcessId(void);
BOOL WINAPI GetProcessTimes(HANDLE process, FILETIME *start, FILETIME *end, FILETIME *kernel, FILETIME *user);
BOOL WINAPI SetThreadStackGuarantee(ULONG *bytes);
_Noreturn void WINAPI ExitProcess(UINT code);

/* ------------------------------------------------ other programs, threads */

typedef struct {
    DWORD cb;
    LPWSTR lpReserved, lpDesktop, lpTitle;
    DWORD dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags;
    WORD wShowWindow, cbReserved2;
    LPBYTE lpReserved2;
    HANDLE hStdInput, hStdOutput, hStdError;
} STARTUPINFOW;
WRK_SIZE(STARTUPINFOW, 104);
typedef struct { HANDLE hProcess, hThread; DWORD dwProcessId, dwThreadId; } PROCESS_INFORMATION;
WRK_SIZE(PROCESS_INFORMATION, 24);
#define STARTF_USESTDHANDLES 0x100
#define CREATE_UNICODE_ENVIRONMENT 0x400
#define HANDLE_FLAG_INHERIT 1
#define DUPLICATE_SAME_ACCESS 2
#define INFINITE 0xFFFFFFFFu
#define WAIT_TIMEOUT 258
typedef DWORD (WINAPI *LPTHREAD_START_ROUTINE)(LPVOID);
BOOL WINAPI CreateProcessW(LPCWSTR program, LPWSTR line, SECURITY_ATTRIBUTES *p, SECURITY_ATTRIBUTES *t, BOOL inherit,
                           DWORD flags, LPVOID variables, LPCWSTR folder, STARTUPINFOW *start,
                           PROCESS_INFORMATION *child);
BOOL WINAPI GetExitCodeProcess(HANDLE process, LPDWORD code);
BOOL WINAPI TerminateProcess(HANDLE process, UINT code);
BOOL WINAPI CreatePipe(HANDLE *read, HANDLE *write, SECURITY_ATTRIBUTES *s, DWORD size);
BOOL WINAPI SetHandleInformation(HANDLE h, DWORD which, DWORD flags);
BOOL WINAPI DuplicateHandle(HANDLE from, HANDLE h, HANDLE to, HANDLE *copy, DWORD access, BOOL inherit, DWORD options);
HANDLE WINAPI CreateThread(SECURITY_ATTRIBUTES *s, SIZE_T stack, LPTHREAD_START_ROUTINE run, LPVOID arg, DWORD flags,
                           LPDWORD id);
DWORD WINAPI WaitForSingleObject(HANDLE h, DWORD ms);
BOOL WINAPI CancelSynchronousIo(HANDLE thread);

/* ------------------------------------------------ windows and what they show */

typedef struct { LONG left, top, right, bottom; } RECT, *LPRECT;
typedef struct { LONG x, y; } POINT;
typedef struct { HWND hwnd; UINT message; WPARAM wParam; LPARAM lParam; DWORD time; POINT pt; } MSG, *LPMSG;
WRK_SIZE(MSG, 48);
typedef LRESULT (CALLBACK *WNDPROC)(HWND, UINT, WPARAM, LPARAM);
typedef struct {
    UINT style;
    WNDPROC lpfnWndProc;
    int cbClsExtra, cbWndExtra;
    HINSTANCE hInstance;
    HICON hIcon;
    HCURSOR hCursor;
    HBRUSH hbrBackground;
    LPCWSTR lpszMenuName, lpszClassName;
} WNDCLASSW;
WRK_SIZE(WNDCLASSW, 72);
typedef struct {
    DWORD biSize;
    LONG biWidth, biHeight;
    WORD biPlanes, biBitCount;
    DWORD biCompression, biSizeImage;
    LONG biXPelsPerMeter, biYPelsPerMeter;
    DWORD biClrUsed, biClrImportant;
} BITMAPINFOHEADER;
typedef struct { BITMAPINFOHEADER bmiHeader; DWORD bmiColors[1]; } BITMAPINFO;
WRK_SIZE(BITMAPINFO, 44);
#define CW_USEDEFAULT ((int)0x80000000)
#define WS_OVERLAPPEDWINDOW 0x00CF0000u
#define WS_VISIBLE 0x10000000u
#define PM_REMOVE 1
#define DIB_RGB_COLORS 0
#define SRCCOPY 0x00CC0020u
enum {
    WM_DESTROY = 0x02, WM_KILLFOCUS = 0x08, WM_CLOSE = 0x10, WM_ERASEBKGND = 0x14,
    WM_KEYDOWN = 0x100, WM_KEYUP = 0x101, WM_SYSKEYDOWN = 0x104, WM_SYSKEYUP = 0x105,
    WM_MOUSEMOVE = 0x200, WM_LBUTTONDOWN = 0x201, WM_LBUTTONUP = 0x202, WM_RBUTTONDOWN = 0x204, WM_RBUTTONUP = 0x205,
    WM_MBUTTONDOWN = 0x207, WM_MBUTTONUP = 0x208,
};
enum {
    VK_BACK = 0x08, VK_TAB = 0x09, VK_RETURN = 0x0D, VK_SHIFT = 0x10, VK_CONTROL = 0x11, VK_MENU = 0x12,
    VK_ESCAPE = 0x1B, VK_SPACE = 0x20, VK_LEFT = 0x25, VK_UP = 0x26, VK_RIGHT = 0x27, VK_DOWN = 0x28,
    VK_NUMPAD0 = 0x60, VK_NUMPAD9 = 0x69, VK_ADD = 0x6B, VK_SUBTRACT = 0x6D, VK_DECIMAL = 0x6E, VK_DIVIDE = 0x6F,
    VK_OEM_1 = 0xBA, VK_OEM_PLUS = 0xBB, VK_OEM_COMMA = 0xBC, VK_OEM_MINUS = 0xBD, VK_OEM_PERIOD = 0xBE,
    VK_OEM_2 = 0xBF, VK_OEM_3 = 0xC0, VK_OEM_4 = 0xDB, VK_OEM_5 = 0xDC, VK_OEM_6 = 0xDD, VK_OEM_7 = 0xDE,
};

#endif
