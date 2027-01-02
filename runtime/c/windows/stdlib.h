/* See windows.h. */
#ifndef WEAR_WINDOWS_STDLIB_H
#define WEAR_WINDOWS_STDLIB_H
#include <stddef.h>

void *malloc(size_t size);
void *calloc(size_t count, size_t size);
void *realloc(void *p, size_t size);
void free(void *p);
void qsort(void *data, size_t n, size_t size, int (*compare)(const void *, const void *));
int atexit(void (*f)(void));
_Noreturn void exit(int code);
_Noreturn void _exit(int code);

#endif
