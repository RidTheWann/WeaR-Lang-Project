/* See windows.h. */
#ifndef WEAR_WINDOWS_TIME_H
#define WEAR_WINDOWS_TIME_H
#include <stddef.h>

typedef long long clock_t;
#define CLOCKS_PER_SEC 10000000
/* The time of the processor, not the time that has passed as the function of Microsoft gives it. */
clock_t clock(void);

#endif
