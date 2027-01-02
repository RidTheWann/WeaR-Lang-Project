/* See windows.h and stdio.h. */
#ifndef WEAR_WINDOWS_PROCESS_H
#define WEAR_WINDOWS_PROCESS_H
#include <windows.h>

#define _getpid ucrt__getpid
int WINAPI _getpid(void);

#endif
