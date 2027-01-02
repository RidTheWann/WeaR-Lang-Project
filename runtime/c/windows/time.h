/* See windows.h and, for the functions with WINAPI, stdio.h. */
#ifndef WEAR_WINDOWS_TIME_H
#define WEAR_WINDOWS_TIME_H
#include <windows.h>

typedef long long time_t, clock_t;
#define CLOCKS_PER_SEC 10000000
/* The time of the processor, not the time that has passed as the function of Microsoft gives it. */
clock_t clock(void);

struct tm { int tm_sec, tm_min, tm_hour, tm_mday, tm_mon, tm_year, tm_wday, tm_yday, tm_isdst; };
#define localtime_s ucrt__localtime64_s
#define _mkgmtime64 ucrt__mkgmtime64
#define strftime ucrt_strftime
int WINAPI localtime_s(struct tm *out, const time_t *t);
time_t WINAPI _mkgmtime64(struct tm *t);
size_t WINAPI strftime(char *out, size_t size, const char *form, const struct tm *t);

#endif
