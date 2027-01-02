/* See windows.h. What game_native.c needs to play sounds; it loads the library itself. */
#ifndef WEAR_WINDOWS_MMSYSTEM_H
#define WEAR_WINDOWS_MMSYSTEM_H
#include <windows.h>

typedef UINT MMRESULT;
typedef HANDLE HWAVEOUT, *LPHWAVEOUT;
typedef struct __attribute__((packed)) {
    WORD wFormatTag, nChannels;
    DWORD nSamplesPerSec, nAvgBytesPerSec;
    WORD nBlockAlign, wBitsPerSample, cbSize;
} WAVEFORMATEX;
WRK_SIZE(WAVEFORMATEX, 18);
typedef const WAVEFORMATEX *LPCWAVEFORMATEX;
typedef struct WAVEHDR {
    LPSTR lpData;
    DWORD dwBufferLength, dwBytesRecorded;
    DWORD_PTR dwUser;
    DWORD dwFlags, dwLoops;
    struct WAVEHDR *lpNext;
    DWORD_PTR reserved;
} WAVEHDR, *LPWAVEHDR;
WRK_SIZE(WAVEHDR, 48);
#define WAVE_FORMAT_PCM 1
#define WAVE_MAPPER ((UINT)-1)
#define CALLBACK_NULL 0
#define WHDR_DONE 1
#define MMSYSERR_NOERROR 0

#endif
