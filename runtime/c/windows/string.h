/* See windows.h. */
#ifndef WEAR_WINDOWS_STRING_H
#define WEAR_WINDOWS_STRING_H
#include <stddef.h>

void *memcpy(void *restrict to, const void *restrict from, size_t n);
void *memmove(void *to, const void *from, size_t n);
void *memset(void *to, int c, size_t n);
int memcmp(const void *a, const void *b, size_t n);
void *memchr(const void *p, int c, size_t n);
size_t strlen(const char *s);
int strcmp(const char *a, const char *b);
char *strchr(const char *s, int c);
size_t wcslen(const wchar_t *s);
int wcsncmp(const wchar_t *a, const wchar_t *b, size_t n);

#endif
