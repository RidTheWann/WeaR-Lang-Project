/* See windows.h. */
#ifndef WEAR_WINDOWS_STDIO_H
#define WEAR_WINDOWS_STDIO_H
#include <stdarg.h>
#include <stddef.h>

int snprintf(char *out, size_t size, const char *form, ...);
int vsnprintf(char *out, size_t size, const char *form, va_list args);

#endif
