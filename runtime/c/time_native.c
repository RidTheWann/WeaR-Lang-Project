/* Native side of std/time.wr: the local time zone and the processor time. */

#include <time.h>
#if defined(_WIN32)
#include <process.h>
#else
#include <unistd.h>
#endif

static bool wt_local(double seconds, struct tm *out) {
    if (!(seconds > -6e10 && seconds < 2.5e11)) return false;
    time_t t = (time_t)seconds;
    if ((double)t > seconds) t--;
#if defined(_WIN32)
    return localtime_s(out, &t) == 0;
#else
    return localtime_r(&t, out) != NULL;
#endif
}

/* Seconds that local time is ahead of UTC at the given moment. */
int64_t wr_time_offset(double seconds) {
    struct tm t;
    if (!wt_local(seconds, &t)) return 0;
#if defined(_WIN32)
    int64_t whole = (int64_t)seconds - ((double)(int64_t)seconds > seconds);
    return _mkgmtime64(&t) - whole;
#else
    return t.tm_gmtoff;
#endif
}

bool wr_time_summer(double seconds) {
    struct tm t;
    return wt_local(seconds, &t) && t.tm_isdst > 0;
}

/* Name of the time zone, such as "CET". */
wr_str *wr_time_zone(double seconds) {
    struct tm t;
    char name[64];
    if (!wt_local(seconds, &t) || strftime(name, sizeof name, "%Z", &t) == 0) return wr_str_from_cstr("");
    return wr_str_from_cstr(name);
}

double wr_time_cpu(void) { return (double)clock() / CLOCKS_PER_SEC; }

int64_t wr_time_pid(void) {
#if defined(_WIN32)
    return _getpid();
#else
    return getpid();
#endif
}
