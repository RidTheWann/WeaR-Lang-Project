/* See windows.h. What is marked with WINAPI is in ucrtbase.dll, which only the full variant loads. It has names of its
 * own in C: the compilers know the usual ones, and clang ignores WINAPI at functions that it knows. */
#ifndef WEAR_WINDOWS_STDIO_H
#define WEAR_WINDOWS_STDIO_H
#include <stdarg.h>
#include <windows.h>

int snprintf(char *out, size_t size, const char *form, ...);
int vsnprintf(char *out, size_t size, const char *form, va_list args);

typedef struct FILE FILE;
#define SEEK_SET 0
#define SEEK_END 2
#define fopen ucrt_fopen
#define _wfopen ucrt__wfopen
#define fread ucrt_fread
#define fwrite ucrt_fwrite
#define fputc ucrt_fputc
#define fseek ucrt_fseek
#define _fseeki64 ucrt__fseeki64
#define _ftelli64 ucrt__ftelli64
#define fclose ucrt_fclose
#define sscanf ucrt_sscanf
FILE *WINAPI fopen(const char *path, const char *mode);
FILE *WINAPI _wfopen(const wchar_t *path, const wchar_t *mode);
size_t WINAPI fread(void *data, size_t size, size_t count, FILE *f);
size_t WINAPI fwrite(const void *data, size_t size, size_t count, FILE *f);
int WINAPI fputc(int c, FILE *f);
int WINAPI fseek(FILE *f, int at, int from);
int WINAPI _fseeki64(FILE *f, long long at, int from);
long long WINAPI _ftelli64(FILE *f);
int WINAPI fclose(FILE *f);
int fprintf(FILE *f, const char *form, ...); /* at most 500 bytes */
/* `long` gets its lower half only, so it has to be 0 before, and the number must not be negative. */
int WINAPI sscanf(const char *text, const char *form, ...);

#endif
