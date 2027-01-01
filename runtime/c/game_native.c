/* Native side of std/game.wr: a small software renderer, shown through SDL2 (loaded with dlopen, so
 * there is no build-time dependency) or the Win32 API. Appended to programs that import `game`.
 *
 * WEAR_GAME_HEADLESS=<frames>  no window; run that many frames of 1/60 s
 * WEAR_GAME_SHOT=<file.ppm>    save the last picture when the game ends
 * WEAR_GAME_KEYS=<k@from-to,>  headless only: hold key k during these frames, e.g. "right@0-30,space@10-11"
 */

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define WG_KEYS 64
static struct {
    int w, h;
    uint32_t *fb;               /* 0xFFRRGGBB */
    bool open, quit, shown;
    double dt, last;
    long frame, headless;       /* headless: number of frames, 0 = windowed */
    const char *script;
    bool down[WG_KEYS], pressed[WG_KEYS], released[WG_KEYS];
    double mx, my;
    bool mdown[3], mpressed[3];
} wg;

/* Key slots: a-z, 0-9, then these names, then one slot for each punctuation character. A slot is a place on the
 * keyboard; runtime/js/game.js knows the same names. */
static const char *const wg_names[] = {
    "left", "right", "up", "down", "space", "enter", "escape", "shift", "ctrl", "alt", "tab", "backspace",
};
static const char wg_punct[] = "`-=[]\\;',./";

/* What a US keyboard gives with Shift, and the same keys without it. */
static const char wg_shifted[] = "~!@#$%^&*()_+{}|:\"<>?", wg_plain[] = "`1234567890-=[]\\;',./";

static char wg_lower(char c) { return c >= 'A' && c <= 'Z' ? (char)(c + 32) : c; }

static int wg_key_slot(const char *n) {
    char c = wg_lower(n[0]);
    if (c && !n[1]) {
        const char *p = strchr(wg_shifted, c);
        if (p) c = wg_plain[p - wg_shifted];
        if (c >= 'a' && c <= 'z') return c - 'a';
        if (c >= '0' && c <= '9') return 26 + c - '0';
        if (c == ' ') return 36 + 4;
        p = strchr(wg_punct, c);
        return p ? 48 + (int)(p - wg_punct) : -1;
    }
    for (int i = 0; i < 12; i++) {
        int at = 0;
        while (n[at] && wg_lower(n[at]) == wg_names[i][at]) at++;
        if (at && !n[at] && !wg_names[i][at]) return 36 + i;
    }
    return -1;
}

static void wg_key_event(int slot, bool is_down) {
    if (slot < 0) return;
    if (is_down && !wg.down[slot]) wg.pressed[slot] = true;
    if (!is_down && wg.down[slot]) wg.released[slot] = true;
    wg.down[slot] = is_down;
}

static void wg_mouse_event(int button, bool is_down) {
    if (button < 0 || button > 2) return;
    if (is_down && !wg.mdown[button]) wg.mpressed[button] = true;
    wg.mdown[button] = is_down;
}

/* ------------------------------------------------------------------- window */

#if defined(_WIN32)
#include <windows.h>
#include <mmsystem.h>

static HWND wg_hwnd;

/* user32, gdi32 and winmm are loaded at run time so that programs link without extra flags. */
#define WG_WIN32(X) \
    X(user32, BOOL, SetProcessDPIAware, (void)) \
    X(user32, ATOM, RegisterClassW, (const WNDCLASSW *)) \
    X(user32, HWND, CreateWindowExW, (DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID)) \
    X(user32, BOOL, AdjustWindowRect, (LPRECT, DWORD, BOOL)) \
    X(user32, LRESULT, DefWindowProcW, (HWND, UINT, WPARAM, LPARAM)) \
    X(user32, BOOL, PeekMessageW, (LPMSG, HWND, UINT, UINT, UINT)) \
    X(user32, BOOL, TranslateMessage, (const MSG *)) \
    X(user32, LRESULT, DispatchMessageW, (const MSG *)) \
    X(user32, HDC, GetDC, (HWND)) \
    X(user32, int, ReleaseDC, (HWND, HDC)) \
    X(user32, BOOL, GetClientRect, (HWND, LPRECT)) \
    X(user32, HCURSOR, LoadCursorW, (HINSTANCE, LPCWSTR)) \
    X(user32, HWND, SetCapture, (HWND)) \
    X(user32, BOOL, ReleaseCapture, (void)) \
    X(gdi32, int, StretchDIBits, (HDC, int, int, int, int, int, int, int, int, const VOID *, const BITMAPINFO *, UINT, DWORD)) \
    X(winmm, MMRESULT, waveOutOpen, (LPHWAVEOUT, UINT, LPCWAVEFORMATEX, DWORD_PTR, DWORD_PTR, DWORD)) \
    X(winmm, MMRESULT, waveOutPrepareHeader, (HWAVEOUT, LPWAVEHDR, UINT)) \
    X(winmm, MMRESULT, waveOutUnprepareHeader, (HWAVEOUT, LPWAVEHDR, UINT)) \
    X(winmm, MMRESULT, waveOutWrite, (HWAVEOUT, LPWAVEHDR, UINT))
#define X(lib, ret, name, args) static ret (WINAPI *wg_##name) args;
WG_WIN32(X)
#undef X

static int wg_vk_slot(WPARAM vk) {
    if (vk >= 'A' && vk <= 'Z') return (int)(vk - 'A');
    if (vk >= '0' && vk <= '9') return 26 + (int)(vk - '0');
    if (vk >= VK_NUMPAD0 && vk <= VK_NUMPAD9) return 26 + (int)(vk - VK_NUMPAD0);
    switch (vk) {
        case VK_LEFT: return 36; case VK_RIGHT: return 37; case VK_UP: return 38; case VK_DOWN: return 39;
        case VK_SPACE: return 40; case VK_RETURN: return 41; case VK_ESCAPE: return 42; case VK_SHIFT: return 43;
        case VK_CONTROL: return 44; case VK_MENU: return 45; case VK_TAB: return 46; case VK_BACK: return 47;
        case VK_OEM_3: return 48; case VK_OEM_MINUS: return 49; case VK_OEM_PLUS: return 50; case VK_OEM_4: return 51;
        case VK_OEM_6: return 52; case VK_OEM_5: return 53; case VK_OEM_1: return 54; case VK_OEM_7: return 55;
        case VK_OEM_COMMA: return 56; case VK_OEM_PERIOD: return 57; case VK_OEM_2: return 58;
        case VK_SUBTRACT: return 49; case VK_ADD: return 50; case VK_DECIMAL: return 57; case VK_DIVIDE: return 58;
    }
    return -1;
}

static LRESULT CALLBACK wg_proc(HWND win, UINT msg, WPARAM wp, LPARAM lp) {
    RECT r;
    switch (msg) {
        case WM_CLOSE: case WM_DESTROY: wg.quit = true; return 0;
        case WM_KEYDOWN: case WM_SYSKEYDOWN: wg_key_event(wg_vk_slot(wp), true); return 0;
        case WM_KEYUP: case WM_SYSKEYUP: wg_key_event(wg_vk_slot(wp), false); return 0;
        case WM_KILLFOCUS: for (int i = 0; i < WG_KEYS; i++) wg_key_event(i, false); return 0;
        case WM_LBUTTONDOWN: wg_SetCapture(win); wg_mouse_event(0, true); return 0;
        case WM_LBUTTONUP: wg_ReleaseCapture(); wg_mouse_event(0, false); return 0;
        case WM_MBUTTONDOWN: wg_mouse_event(1, true); return 0;
        case WM_MBUTTONUP: wg_mouse_event(1, false); return 0;
        case WM_RBUTTONDOWN: wg_mouse_event(2, true); return 0;
        case WM_RBUTTONUP: wg_mouse_event(2, false); return 0;
        case WM_MOUSEMOVE:
            wg_GetClientRect(win, &r);
            if (r.right > 0 && r.bottom > 0) {
                wg.mx = (double)(short)LOWORD(lp) * wg.w / r.right;
                wg.my = (double)(short)HIWORD(lp) * wg.h / r.bottom;
            }
            return 0;
        case WM_ERASEBKGND: return 1;
    }
    return wg_DefWindowProcW(win, msg, wp, lp);
}

static bool wg_sys_open(const char *title) {
#define X(lib, ret, name, args) { \
        union { FARPROC p; ret (WINAPI *f) args; } u; \
        HMODULE m = LoadLibraryA(#lib ".dll"); \
        u.p = m ? GetProcAddress(m, #name) : NULL; \
        if (!u.p) return false; \
        wg_##name = u.f; }
    WG_WIN32(X)
#undef X
    wg_SetProcessDPIAware();
    WNDCLASSW wc;
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = wg_proc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"WearGame";
    wc.hCursor = wg_LoadCursorW(NULL, (LPCWSTR)(uintptr_t)32512 /* IDC_ARROW */);
    wg_RegisterClassW(&wc);
    WCHAR wide[256];
    if (!MultiByteToWideChar(CP_UTF8, 0, title, -1, wide, 256)) wide[0] = 0;
    RECT r = { 0, 0, wg.w, wg.h };
    DWORD style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
    wg_AdjustWindowRect(&r, style, FALSE);
    wg_hwnd = wg_CreateWindowExW(0, L"WearGame", wide, style, CW_USEDEFAULT, CW_USEDEFAULT,
                                 r.right - r.left, r.bottom - r.top, NULL, NULL, wc.hInstance, NULL);
    return wg_hwnd != NULL;
}

static void wg_sys_poll(void) {
    MSG m;
    while (wg_PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) {
        wg_TranslateMessage(&m);
        wg_DispatchMessageW(&m);
    }
}

static void wg_sys_present(void) {
    BITMAPINFO bi;
    RECT r;
    memset(&bi, 0, sizeof bi);
    bi.bmiHeader.biSize = sizeof bi.bmiHeader;
    bi.bmiHeader.biWidth = wg.w;
    bi.bmiHeader.biHeight = -wg.h; /* top-down */
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    HDC dc = wg_GetDC(wg_hwnd);
    wg_GetClientRect(wg_hwnd, &r);
    wg_StretchDIBits(dc, 0, 0, r.right, r.bottom, 0, 0, wg.w, wg.h, wg.fb, &bi, DIB_RGB_COLORS, SRCCOPY);
    wg_ReleaseDC(wg_hwnd, dc);
}

/* Windows mixes what sounds on several outputs. An output that is done is used again; when all of them are busy,
 * the sound is left out. Takes over `samples`. */
static void wg_sys_play(float *samples, int n, int rate) {
    static struct { HWAVEOUT out; WAVEHDR head; } voices[32], *v = NULL;
    for (int i = 0; i < 32; i++) {
        v = &voices[i];
        if (!v->out || v->head.dwFlags & WHDR_DONE) break;
        v = NULL;
    }
    if (v && !v->out) {
        WAVEFORMATEX format = { WAVE_FORMAT_PCM, 1, (DWORD)rate, (DWORD)rate * 2, 2, 16, 0 };
        if (wg_waveOutOpen(&v->out, WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) != MMSYSERR_NOERROR) {
            v->out = NULL;
            v = NULL;
        }
    }
    if (!v) {
        free(samples);
        return;
    }
    if (v->head.lpData) {
        wg_waveOutUnprepareHeader(v->out, &v->head, sizeof v->head);
        free(v->head.lpData);
    }
    char *bytes = (char *)samples;
    for (int i = 0; i < n; i++) {
        int16_t s = (int16_t)(samples[i] * 32767);
        memcpy(bytes + 2 * i, &s, 2);
    }
    memset(&v->head, 0, sizeof v->head);
    v->head.lpData = bytes;
    v->head.dwBufferLength = (DWORD)n * 2;
    wg_waveOutPrepareHeader(v->out, &v->head, sizeof v->head);
    if (wg_waveOutWrite(v->out, &v->head, sizeof v->head) != MMSYSERR_NOERROR) v->head.dwFlags |= WHDR_DONE;
}

#else /* SDL2 */
#include <dlfcn.h>

/* The few declarations of the stable SDL2 ABI that are needed. */
#define WG_SDL(X) \
    X(int, SDL_Init, (uint32_t)) \
    X(int, SDL_InitSubSystem, (uint32_t)) \
    X(void *, SDL_CreateWindow, (const char *, int, int, int, int, uint32_t)) \
    X(void *, SDL_CreateRenderer, (void *, int, uint32_t)) \
    X(int, SDL_RenderSetLogicalSize, (void *, int, int)) \
    X(void *, SDL_CreateTexture, (void *, uint32_t, int, int, int)) \
    X(int, SDL_UpdateTexture, (void *, const void *, const void *, int)) \
    X(int, SDL_RenderClear, (void *)) \
    X(int, SDL_RenderCopy, (void *, void *, const void *, const void *)) \
    X(void, SDL_RenderPresent, (void *)) \
    X(int, SDL_PollEvent, (void *)) \
    X(uint32_t, SDL_OpenAudioDevice, (const char *, int, const void *, void *, int)) \
    X(void, SDL_LockAudioDevice, (uint32_t)) \
    X(void, SDL_UnlockAudioDevice, (uint32_t)) \
    X(void, SDL_PauseAudioDevice, (uint32_t, int)) \
    X(void, SDL_Quit, (void))
#define X(ret, name, args) static ret (*wg_##name) args;
WG_SDL(X)
#undef X
static void *wg_ren, *wg_tex;

static int wg_scancode_slot(int32_t sc) {
    if (sc >= 4 && sc <= 29) return sc - 4;       /* a-z */
    if (sc >= 30 && sc <= 38) return 26 + sc - 29; /* 1-9 */
    if (sc >= 89 && sc <= 97) return 26 + sc - 88; /* 1-9 of the number pad */
    switch (sc) {
        case 39: case 98: return 26;
        case 84: return 58; case 86: return 49; case 87: return 50; case 99: return 57;
        case 80: return 36; case 79: return 37; case 82: return 38; case 81: return 39;
        case 44: return 40; case 40: case 88: return 41; case 41: return 42;
        case 225: case 229: return 43; case 224: case 228: return 44; case 226: case 230: return 45;
        case 43: return 46; case 42: return 47;
        case 53: return 48; case 45: return 49; case 46: return 50; case 47: return 51; case 48: return 52;
        case 49: return 53; case 51: return 54; case 52: return 55; case 54: return 56; case 55: return 57; case 56: return 58;
    }
    return -1;
}

static bool wg_sys_open(const char *title) {
    static const char *const libs[] = {
        "libSDL2-2.0.so.0", "libSDL2.so", "libSDL2-2.0.0.dylib", "libSDL2.dylib",
        "/opt/homebrew/lib/libSDL2.dylib", "/usr/local/lib/libSDL2.dylib",
        "/Library/Frameworks/SDL2.framework/SDL2",
    };
    void *lib = NULL;
    for (size_t i = 0; i < sizeof libs / sizeof *libs && !lib; i++) lib = dlopen(libs[i], RTLD_NOW | RTLD_LOCAL);
    if (!lib) return false;
#define X(ret, name, args) { \
        void *p = dlsym(lib, #name); \
        if (!p) return false; \
        memcpy(&wg_##name, &p, sizeof p); }
    WG_SDL(X)
#undef X
    if (wg_SDL_Init(0x20 /* VIDEO */) != 0) return false;
    void *win = wg_SDL_CreateWindow(title, 0x2FFF0000, 0x2FFF0000, wg.w, wg.h, 0x4 | 0x20 | 0x2000 /* SHOWN | RESIZABLE | HIGHDPI */);
    if (!win) return false;
    wg_ren = wg_SDL_CreateRenderer(win, -1, 0x4 /* PRESENTVSYNC */);
    if (!wg_ren) wg_ren = wg_SDL_CreateRenderer(win, -1, 0);
    if (!wg_ren) return false;
    wg_SDL_RenderSetLogicalSize(wg_ren, wg.w, wg.h);
    wg_tex = wg_SDL_CreateTexture(wg_ren, 0x16362004 /* ARGB8888 */, 1 /* STREAMING */, wg.w, wg.h);
    return wg_tex != NULL;
}

static void wg_sys_poll(void) {
    union { uint32_t type; unsigned char b[128]; int32_t i[32]; } e;
    while (wg_SDL_PollEvent(&e)) {
        switch (e.type) {
            case 0x100: wg.quit = true; break;
            case 0x200: /* window event: focus lost */
                if (e.b[12] == 13) for (int i = 0; i < WG_KEYS; i++) wg_key_event(i, false);
                break;
            case 0x300: wg_key_event(wg_scancode_slot(e.i[4]), true); break;
            case 0x301: wg_key_event(wg_scancode_slot(e.i[4]), false); break;
            case 0x400: wg.mx = e.i[5]; wg.my = e.i[6]; break;
            case 0x401: case 0x402:
                wg.mx = e.i[5]; wg.my = e.i[6];
                wg_mouse_event(e.b[16] - 1, e.type == 0x401);
                break;
        }
    }
}

static void wg_sys_present(void) {
    wg_SDL_UpdateTexture(wg_tex, NULL, wg.fb, wg.w * 4);
    wg_SDL_RenderClear(wg_ren);
    wg_SDL_RenderCopy(wg_ren, wg_tex, NULL, NULL);
    wg_SDL_RenderPresent(wg_ren);
}

/* The sounds that can be heard. A thread of SDL mixes them, so they only change while the device is locked. */
static struct { float *samples; int n, at; } wg_voices[32];

static void wg_mix(void *user, uint8_t *stream, int bytes) {
    float *out = (float *)(void *)stream;
    (void)user;
    for (int i = 0; i < bytes / 4; i++) {
        float sum = 0;
        for (int k = 0; k < 32; k++)
            if (wg_voices[k].at < wg_voices[k].n) sum += wg_voices[k].samples[wg_voices[k].at++];
        out[i] = sum < -1 ? -1 : sum > 1 ? 1 : sum;
    }
}

/* Takes over `samples`. When all places are taken, the sound is left out. */
static void wg_sys_play(float *samples, int n, int rate) {
    static uint32_t dev;
    static bool failed;
    if (!dev && !failed) {
        struct {
            int freq; uint16_t format; uint8_t channels, silence; uint16_t samples, pad; uint32_t size;
            void (*mix)(void *, uint8_t *, int); void *user;
        } spec;
        memset(&spec, 0, sizeof spec);
        spec.freq = rate;
        spec.format = 0x8120; /* float, little endian */
        spec.channels = 1;
        spec.samples = 512;
        spec.mix = wg_mix;
        if (wg_SDL_InitSubSystem(0x10) == 0) dev = wg_SDL_OpenAudioDevice(NULL, 0, &spec, NULL, 0);
        failed = !dev;
        if (dev) wg_SDL_PauseAudioDevice(dev, 0);
    }
    if (dev) {
        wg_SDL_LockAudioDevice(dev);
        for (int k = 0; k < 32; k++) {
            if (wg_voices[k].at < wg_voices[k].n) continue;
            float *old = wg_voices[k].samples;
            wg_voices[k].samples = samples;
            wg_voices[k].n = n;
            wg_voices[k].at = 0;
            samples = old;
            break;
        }
        wg_SDL_UnlockAudioDevice(dev);
    }
    free(samples);
}
#endif

/* -------------------------------------------------------------- life cycle */

static void wg_shot(void) {
    const char *path = getenv("WEAR_GAME_SHOT");
    FILE *f = path && *path ? fopen(path, "wb") : NULL;
    if (!f) return;
    fprintf(f, "P6\n%d %d\n255\n", wg.w, wg.h);
    for (int i = 0; i < wg.w * wg.h; i++) {
        uint32_t c = wg.fb[i];
        fputc((int)(c >> 16 & 255), f); fputc((int)(c >> 8 & 255), f); fputc((int)(c & 255), f);
    }
    fclose(f);
}

bool wr_game_open(const wr_str *title, int64_t w, int64_t h) {
    if (w < 1 || h < 1 || w > 16384 || h > 16384) return false;
    free(wg.fb);
    memset(&wg, 0, sizeof wg);
    wg.w = (int)w;
    wg.h = (int)h;
    wg.fb = malloc((size_t)w * (size_t)h * 4);
    if (!wg.fb) return false;
    for (int64_t i = 0; i < w * h; i++) wg.fb[i] = 0xFF000000u;
    const char *hl = getenv("WEAR_GAME_HEADLESS");
    if (hl && *hl) {
        wg.headless = atol(hl);
        if (wg.headless < 1) wg.headless = 1;
        wg.script = getenv("WEAR_GAME_KEYS");
        return wg.open = true;
    }
    return wg.open = wg_sys_open(title->data);
}

/* "right@0-30,space@10-11": presses and releases keys at the given frames. */
static void wg_play_script(void) {
    const char *p = wg.script;
    while (p && *p) {
        char name[16];
        long from = 0, to = 0;
        int used = 0;
        if (sscanf(p, "%15[^@]@%ld-%ld%n", name, &from, &to, &used) < 3 || !used) return;
        if (wg.frame == from) wg_key_event(wg_key_slot(name), true);
        if (wg.frame == to) wg_key_event(wg_key_slot(name), false);
        p += used;
        if (*p == ',') p++;
    }
}

bool wr_game_begin(void) {
    if (!wg.open) return false;
    if (wg.quit || (wg.headless && wg.frame >= wg.headless)) {
        wg_shot();
        return false;
    }
    if (wg.headless) {
        wg.dt = 1.0 / 60;
        wg_play_script();
        return true;
    }
    wg_sys_poll();
    if (wg.quit) {
        wg_shot();
        return false;
    }
    double now = wr_time_mono();
    /* Displays without vsync, and hidden windows, must not spin the CPU. */
    if (wg.last > 0 && now - wg.last < 0.004) {
        wr_sleep(1.0 / 60 - (now - wg.last));
        now = wr_time_mono();
    }
    wg.dt = wg.last > 0 ? now - wg.last : 1.0 / 60;
    if (wg.dt > 0.1) wg.dt = 0.1;
    wg.last = now;
    return true;
}

void wr_game_end(void) {
    if (!wg.headless) wg_sys_present();
    memset(wg.pressed, 0, sizeof wg.pressed);
    memset(wg.released, 0, sizeof wg.released);
    memset(wg.mpressed, 0, sizeof wg.mpressed);
    wg.frame++;
}

double wr_game_delta(void) { return wg.dt; }
int64_t wr_game_width(void) { return wg.w; }
int64_t wr_game_height(void) { return wg.h; }
void wr_game_quit(void) { wg.quit = true; }

/* -1: there is no such key. */
int64_t wr_game_key(const wr_str *name, int64_t mode) {
    int s = wg_key_slot(name->data);
    if (s < 0) return -1;
    return mode == 0 ? wg.down[s] : mode == 1 ? wg.pressed[s] : wg.released[s];
}

double wr_game_mouse(int64_t what) {
    if (what == 0) return wg.mx;
    if (what == 1) return wg.my;
    if (what >= 2 && what <= 4) return wg.mdown[what - 2];
    if (what >= 5 && what <= 7) return wg.mpressed[what - 5];
    return 0;
}

/* ----------------------------------------------------------------- drawing */

/* Colors carry the inverted alpha in the top byte: plain 0xRRGGBB is opaque. */
static inline void wg_blend(uint32_t *p, uint32_t c, uint32_t a) {
    if (a >= 255) { *p = 0xFF000000u | (c & 0xFFFFFF); return; }
    uint32_t d = *p, ia = 255 - a;
    uint32_t rb = ((c & 0xFF00FF) * a + (d & 0xFF00FF) * ia + 0x800080);
    uint32_t g = ((c & 0x00FF00) * a + (d & 0x00FF00) * ia + 0x008000);
    rb = (rb + ((rb >> 8) & 0xFF00FF)) >> 8 & 0xFF00FF;
    g = (g + ((g >> 8) & 0x00FF00)) >> 8 & 0x00FF00;
    *p = 0xFF000000u | rb | g;
}

static inline uint32_t wg_alpha(int64_t c) { return 255 - (uint32_t)(c >> 24 & 255); }

static double wg_clip(double v, double lo, double hi) { return !(v > lo) ? lo : v > hi ? hi : v; } /* nan is `lo` */

/* One row from x0 to x1 (exclusive) with fractional coverage at both ends. `cov` scales the alpha. */
static void wg_span(int y, double x0, double x1, uint32_t c, double alpha) {
    if (y < 0 || y >= wg.h || !(x0 < wg.w) || !(x1 > 0)) return;
    x0 = wg_clip(x0, 0, wg.w);
    x1 = wg_clip(x1, 0, wg.w);
    if (!(x1 > x0)) return;
    uint32_t *row = wg.fb + (size_t)y * (size_t)wg.w;
    int a = (int)x0, b = (int)x1;
    if (a == b) { wg_blend(row + a, c, (uint32_t)(alpha * (x1 - x0) + 0.5)); return; }
    if (x0 > a) { wg_blend(row + a, c, (uint32_t)(alpha * (a + 1 - x0) + 0.5)); a++; }
    uint32_t full = (uint32_t)(alpha + 0.5);
    if (full >= 255) {
        uint32_t solid = 0xFF000000u | (c & 0xFFFFFF);
        for (int x = a; x < b; x++) row[x] = solid;
    } else {
        for (int x = a; x < b; x++) wg_blend(row + x, c, full);
    }
    if (b < wg.w && x1 > b) wg_blend(row + b, c, (uint32_t)(alpha * (x1 - b) + 0.5));
}

void wr_game_clear(int64_t color) {
    if (!wg.fb) return;
    uint32_t c = 0xFF000000u | ((uint32_t)color & 0xFFFFFF);
    for (size_t i = 0, n = (size_t)wg.w * (size_t)wg.h; i < n; i++) wg.fb[i] = c;
}

void wr_game_rect(double x, double y, double w, double h, int64_t color) {
    if (!wg.fb) return;
    if (w < 0) { x += w; w = -w; }
    if (h < 0) { y += h; h = -h; }
    if (!(w > 0) || !(h > 0) || !(x < wg.w) || !(y < wg.h) || !(x + w > 0) || !(y + h > 0)) return;
    double y0 = wg_clip(y, 0, wg.h), y1 = wg_clip(y + h, 0, wg.h), a = wg_alpha(color);
    for (int row = (int)y0; row < y1; row++) {
        double top = row > y0 ? row : y0, bottom = row + 1 < y1 ? row + 1 : y1;
        wg_span(row, x, x + w, (uint32_t)color, a * (bottom - top));
    }
}

void wr_game_circle(double cx, double cy, double r, int64_t color) {
    if (!wg.fb || !(r > 0)) return;
    double a = wg_alpha(color);
    int y0 = (int)wg_clip(floor(cy - r - 1), 0, wg.h), y1 = (int)wg_clip(ceil(cy + r + 1), 0, wg.h);
    for (int y = y0; y < y1; y++) {
        double dy = y + 0.5 - cy, outer = (r + 0.5) * (r + 0.5) - dy * dy;
        if (outer <= 0) continue;
        outer = sqrt(outer);
        double in2 = (r - 0.5) * (r - 0.5) - dy * dy, inner = r > 0.5 && in2 > 0 ? sqrt(in2) : 0;
        int xa = (int)wg_clip(floor(cx - outer), 0, wg.w), xb = (int)wg_clip(ceil(cx + outer), 0, wg.w);
        int ia = (int)wg_clip(ceil(cx - inner), xa, xb), ib = (int)wg_clip(floor(cx + inner), ia, xb);
        if (inner <= 0) ia = ib = xb;
        uint32_t *row = wg.fb + (size_t)y * (size_t)wg.w;
        for (int x = xa; x < xb; x++) {
            if (x == ia && ib > ia) {
                wg_span(y, ia, ib, (uint32_t)color, a);
                x = ib;
                if (x >= xb) break;
            }
            double dx = x + 0.5 - cx, cover = r + 0.5 - sqrt(dx * dx + dy * dy);
            if (cover > 0) wg_blend(row + x, (uint32_t)color, (uint32_t)(a * (cover < 1 ? cover : 1) + 0.5));
        }
    }
}

/* Convex polygon with four samples per row. */
static void wg_polygon(const double *px, const double *py, int n, int64_t color) {
    if (!wg.fb) return;
    double lo = py[0], hi = py[0], a = wg_alpha(color);
    for (int i = 1; i < n; i++) { lo = fmin(lo, py[i]); hi = fmax(hi, py[i]); }
    int y0 = (int)wg_clip(floor(lo), 0, wg.h), y1 = (int)wg_clip(ceil(hi), 0, wg.h);
    for (int y = y0; y < y1; y++) {
        for (int s = 0; s < 4; s++) {
            double sy = y + (s + 0.5) / 4, xa = INFINITY, xb = -INFINITY;
            for (int i = 0; i < n; i++) {
                int j = (i + 1) % n;
                double ya = py[i], yb = py[j];
                if ((ya <= sy) == (yb <= sy)) continue;
                double x = px[i] + (sy - ya) / (yb - ya) * (px[j] - px[i]);
                xa = fmin(xa, x);
                xb = fmax(xb, x);
            }
            /* Four blends must add up to the wanted alpha: opaque rows use 1/4, 1/3, 1/2, 1,
             * others b with 1 - (1-b)^4 = a. */
            double part = a >= 255 ? 255.0 / (4 - s) : 255 * (1 - pow(1 - a / 255, 0.25));
            if (xb > xa) wg_span(y, xa, xb, (uint32_t)color, part);
        }
    }
}

void wr_game_triangle(double x1, double y1, double x2, double y2, double x3, double y3, int64_t color) {
    double px[3] = { x1, x2, x3 }, py[3] = { y1, y2, y3 };
    wg_polygon(px, py, 3, color);
}

void wr_game_line(double x1, double y1, double x2, double y2, double width, int64_t color) {
    double dx = x2 - x1, dy = y2 - y1, len = sqrt(dx * dx + dy * dy);
    if (!(len > 0) || !(width > 0)) return;
    double nx = -dy / len * width / 2, ny = dx / len * width / 2;
    double px[4] = { x1 + nx, x2 + nx, x2 - nx, x1 - nx }, py[4] = { y1 + ny, y2 + ny, y2 - ny, y1 - ny };
    wg_polygon(px, py, 4, color);
}

/* 5x8 font, one byte per column, lowest bit on top, characters 32..126; the last row holds descenders. */
static const unsigned char wg_font[95][5] = {
    {0x00,0x00,0x00,0x00,0x00},{0x00,0x00,0x5F,0x00,0x00},{0x00,0x07,0x00,0x07,0x00},{0x14,0x7F,0x14,0x7F,0x14},
    {0x24,0x2A,0x7F,0x2A,0x12},{0x23,0x13,0x08,0x64,0x62},{0x36,0x49,0x55,0x22,0x50},{0x00,0x05,0x03,0x00,0x00},
    {0x00,0x1C,0x22,0x41,0x00},{0x00,0x41,0x22,0x1C,0x00},{0x14,0x08,0x3E,0x08,0x14},{0x08,0x08,0x3E,0x08,0x08},
    {0x00,0xA0,0x60,0x00,0x00},{0x08,0x08,0x08,0x08,0x08},{0x00,0x60,0x60,0x00,0x00},{0x20,0x10,0x08,0x04,0x02},
    {0x3E,0x51,0x49,0x45,0x3E},{0x00,0x42,0x7F,0x40,0x00},{0x42,0x61,0x51,0x49,0x46},{0x21,0x41,0x45,0x4B,0x31},
    {0x18,0x14,0x12,0x7F,0x10},{0x27,0x45,0x45,0x45,0x39},{0x3C,0x4A,0x49,0x49,0x30},{0x01,0x71,0x09,0x05,0x03},
    {0x36,0x49,0x49,0x49,0x36},{0x06,0x49,0x49,0x29,0x1E},{0x00,0x36,0x36,0x00,0x00},{0x00,0x56,0x36,0x00,0x00},
    {0x08,0x14,0x22,0x41,0x00},{0x14,0x14,0x14,0x14,0x14},{0x00,0x41,0x22,0x14,0x08},{0x02,0x01,0x51,0x09,0x06},
    {0x32,0x49,0x79,0x41,0x3E},{0x7E,0x11,0x11,0x11,0x7E},{0x7F,0x49,0x49,0x49,0x36},{0x3E,0x41,0x41,0x41,0x22},
    {0x7F,0x41,0x41,0x22,0x1C},{0x7F,0x49,0x49,0x49,0x41},{0x7F,0x09,0x09,0x09,0x01},{0x3E,0x41,0x49,0x49,0x7A},
    {0x7F,0x08,0x08,0x08,0x7F},{0x00,0x41,0x7F,0x41,0x00},{0x20,0x40,0x41,0x3F,0x01},{0x7F,0x08,0x14,0x22,0x41},
    {0x7F,0x40,0x40,0x40,0x40},{0x7F,0x02,0x0C,0x02,0x7F},{0x7F,0x04,0x08,0x10,0x7F},{0x3E,0x41,0x41,0x41,0x3E},
    {0x7F,0x09,0x09,0x09,0x06},{0x3E,0x41,0x51,0x21,0x5E},{0x7F,0x09,0x19,0x29,0x46},{0x46,0x49,0x49,0x49,0x31},
    {0x01,0x01,0x7F,0x01,0x01},{0x3F,0x40,0x40,0x40,0x3F},{0x1F,0x20,0x40,0x20,0x1F},{0x3F,0x40,0x38,0x40,0x3F},
    {0x63,0x14,0x08,0x14,0x63},{0x07,0x08,0x70,0x08,0x07},{0x61,0x51,0x49,0x45,0x43},{0x00,0x7F,0x41,0x41,0x00},
    {0x02,0x04,0x08,0x10,0x20},{0x00,0x41,0x41,0x7F,0x00},{0x04,0x02,0x01,0x02,0x04},{0x40,0x40,0x40,0x40,0x40},
    {0x00,0x01,0x02,0x04,0x00},{0x20,0x54,0x54,0x54,0x78},{0x7F,0x48,0x44,0x44,0x38},{0x38,0x44,0x44,0x44,0x20},
    {0x38,0x44,0x44,0x48,0x7F},{0x38,0x54,0x54,0x54,0x18},{0x08,0x7E,0x09,0x01,0x02},{0x18,0xA4,0xA4,0xA4,0x7C},
    {0x7F,0x08,0x04,0x04,0x78},{0x00,0x44,0x7D,0x40,0x00},{0x40,0x80,0x84,0x7D,0x00},{0x7F,0x10,0x28,0x44,0x00},
    {0x00,0x41,0x7F,0x40,0x00},{0x7C,0x04,0x18,0x04,0x78},{0x7C,0x08,0x04,0x04,0x78},{0x38,0x44,0x44,0x44,0x38},
    {0xFC,0x24,0x24,0x24,0x18},{0x18,0x24,0x24,0x24,0xFC},{0x7C,0x08,0x04,0x04,0x08},{0x48,0x54,0x54,0x54,0x20},
    {0x04,0x3F,0x44,0x40,0x20},{0x3C,0x40,0x40,0x20,0x7C},{0x1C,0x20,0x40,0x20,0x1C},{0x3C,0x40,0x30,0x40,0x3C},
    {0x44,0x28,0x10,0x28,0x44},{0x1C,0xA0,0xA0,0xA0,0x7C},{0x44,0x64,0x54,0x4C,0x44},{0x00,0x08,0x36,0x41,0x00},
    {0x00,0x00,0x7F,0x00,0x00},{0x00,0x41,0x36,0x08,0x00},{0x10,0x08,0x08,0x10,0x08},
};

void wr_game_text(const wr_str *s, double x, double y, double size, int64_t color) {
    if (!(size > 0)) return;
    double px = size / 10; /* one font pixel: 6 columns make the documented advance of 0.6 * size */
    y += px * 1.2;
    for (wr_len i = 0; i < s->len; i++) {
        unsigned char ch = (unsigned char)s->data[i];
        if ((ch & 0xC0) == 0x80) continue; /* inside a multi-byte character */
        const unsigned char *g = ch >= 32 && ch < 127 ? wg_font[ch - 32] : NULL;
        for (int col = 0; col < 5; col++) {
            unsigned bits = g ? g[col] : ch >= 128 ? (col % 4 ? 0x41 : 0x7F) : 0; /* unknown: a box */
            for (int row = 0; row < 8; row++) {
                if (!(bits >> row & 1)) continue;
                int run = 1;
                while (bits >> (row + run) & 1) run++;
                /* Whole pixels: neighbouring font pixels must not show seams. */
                double x0 = floor(x + col * px + 0.5), x1 = floor(x + (col + 1) * px + 0.5);
                double y0 = floor(y + row * px + 0.5), y1 = floor(y + (row + run) * px + 0.5);
                wr_game_rect(x0, y0, x1 > x0 ? x1 - x0 : 1, y1 > y0 ? y1 - y0 : 1, color);
                row += run;
            }
        }
        x += 6 * px;
    }
}

/* ------------------------------------------------------------------ images */

/* `next` links the free places; `px` is NULL there. */
static struct wg_image { int w, h, next; uint32_t *px; } *wg_images;
static int wg_image_count, wg_image_free = -1;

int64_t wr_game_image_new(int64_t w, int64_t h) {
    if (w < 1) w = 1;
    if (h < 1) h = 1;
    if (w > 16384 || h > 16384) return -1;
    if (wg_image_free < 0) {
        struct wg_image *grown = realloc(wg_images, sizeof *grown * (size_t)(wg_image_count + 1));
        if (!grown) return -1;
        wg_images = grown;
        wg_images[wg_image_count] = (struct wg_image){ 0, 0, -1, NULL };
        wg_image_free = wg_image_count++;
    }
    int id = wg_image_free;
    struct wg_image im = { (int)w, (int)h, -1, malloc((size_t)w * (size_t)h * 4) };
    if (!im.px) return -1;
    for (int64_t i = 0; i < w * h; i++) im.px[i] = 0xFF000000u; /* fully transparent */
    wg_image_free = wg_images[id].next;
    wg_images[id] = im;
    return id;
}

/* The last reference to the Image is gone. */
void wr_game_image_free(int64_t id) {
    if (id < 0 || id >= wg_image_count) return;
    free(wg_images[id].px);
    wg_images[id] = (struct wg_image){ 0, 0, wg_image_free, NULL };
    wg_image_free = (int)id;
}

void wr_game_image_set(int64_t id, int64_t x, int64_t y, int64_t color) {
    if (id < 0 || id >= wg_image_count) return;
    struct wg_image *im = &wg_images[id];
    if (x >= 0 && y >= 0 && x < im->w && y < im->h) im->px[y * im->w + x] = (uint32_t)color;
}

void wr_game_image_draw(int64_t id, double x, double y, double w, double h, bool flip) {
    if (id < 0 || id >= wg_image_count || !wg.fb || !(w > 0) || !(h > 0)) return;
    struct wg_image *im = &wg_images[id];
    int x0 = (int)wg_clip(floor(x + 0.5), 0, wg.w), x1 = (int)wg_clip(floor(x + w + 0.5), 0, wg.w);
    int y0 = (int)wg_clip(floor(y + 0.5), 0, wg.h), y1 = (int)wg_clip(floor(y + h + 0.5), 0, wg.h);
    for (int py = y0; py < y1; py++) {
        int sy = (int)wg_clip((py + 0.5 - y) / h * im->h, 0, im->h - 1);
        uint32_t *row = wg.fb + (size_t)py * (size_t)wg.w;
        for (int px = x0; px < x1; px++) {
            int sx = (int)wg_clip((px + 0.5 - x) / w * im->w, 0, im->w - 1);
            uint32_t c = im->px[(size_t)sy * (size_t)im->w + (size_t)(flip ? im->w - 1 - sx : sx)];
            uint32_t a = 255 - (c >> 24);
            if (a) wg_blend(row + px, c, a);
        }
    }
}

/* ------------------------------------------------------------------- sound */

void wr_game_beep(double freq, double seconds, double volume, int64_t shape) {
    enum { RATE = 44100 };
    if (wg.headless || !wg.open || !(seconds > 0) || !(volume > 0) || !isfinite(freq)) return;
    if (seconds > 10) seconds = 10;
    if (volume > 1) volume = 1;
    int n = (int)(seconds * RATE);
    float *buf = malloc((size_t)n * sizeof *buf);
    if (!buf) return;
    uint32_t noise = 0x12345678u;
    double phase = 0;
    for (int i = 0; i < n; i++) {
        double v;
        noise ^= noise << 13; noise ^= noise >> 17; noise ^= noise << 5;
        if (shape == 1) v = sin(phase * 6.283185307179586);
        else if (shape == 2) v = 2 * phase - 1;
        else if (shape == 3) v = noise / 2147483648.0 - 1;
        else v = phase < 0.5 ? 1 : -1;
        phase += freq / RATE;
        phase -= floor(phase);
        buf[i] = (float)(v * volume * pow(0.001, (double)i / n));
    }
    wg_sys_play(buf, n, RATE);
}
