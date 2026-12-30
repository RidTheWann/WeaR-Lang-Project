/* Command line access to the number formatting and parsing of the runtime, for compare_python.py.
 *   fmt64  < 8-byte patterns     fmt32 < 4-byte patterns
 *   fixed  < (8-byte pattern, 8-byte digit count) pairs
 *   parse  < one number per line; prints the bits in hexadecimal, or "-" when it is rejected
 *   pow10    prints the table of powers of ten
 *   float32  checks every positive finite float: round trip and shortest digits (minutes) */
#include "../wear_rt.h"
const char *const wr_files[] = {"rt_tool"};
#include "../wear_rt.c"

/* Shortest digits by trial, to check wr_fmt_f32 without another implementation. */
static int shortest_len(float v) {
    char b[64];
    for (int n = 0; n < 9; n++) {
        snprintf(b, sizeof b, "%.*e", n, (double)v);
        if (strtof(b, NULL) == v) return n + 1;
    }
    return 0;
}

int main(int argc, char **argv) {
    wr_rt_init(argc, argv);
    const char *mode = argc > 1 ? argv[1] : "";
    uint64_t rec[2];
    char buf[WR_FLOAT_BUF];
    if (!strcmp(mode, "fmt64")) {
        while (fread(rec, 8, 1, stdin) == 1) {
            wr_write_f64(1, wr_f64_from_bits(rec[0]));
            wr_write(1, "\n", 1);
        }
    } else if (!strcmp(mode, "fmt32")) {
        float v;
        while (fread(&v, 4, 1, stdin) == 1) {
            wr_write_f32(1, v);
            wr_write(1, "\n", 1);
        }
    } else if (!strcmp(mode, "fixed")) {
        while (fread(rec, 8, 2, stdin) == 2) {
            wr_str *s = wr_f64_to_fixed(wr_f64_from_bits(rec[0]), (int64_t)rec[1]);
            wr_write_str(1, s);
            wr_write(1, "\n", 1);
            wr_str_release(s);
        }
    } else if (!strcmp(mode, "parse")) {
        for (wr_str *s; (s = wr_read_line(false)); wr_str_release(s)) {
            double v;
            int n = 0;
            if (wr_parse_float(s, &v)) {
                n = snprintf(buf, sizeof buf, "%016llx\n", (unsigned long long)wr_f64_bits(v));
            } else {
                n = snprintf(buf, sizeof buf, "-\n");
            }
            wr_write(1, buf, n);
        }
    } else if (!strcmp(mode, "pow10")) {
        for (int k = WR_P10_MIN; k <= WR_P10_MAX; k++) {
            uint64_t hi, lo;
            wr_pow10_u128(k, &hi, &lo);
            printf("%d %016llx%016llx\n", k, (unsigned long long)hi, (unsigned long long)lo);
        }
    } else if (!strcmp(mode, "float32")) {
        uint32_t step = argc > 2 ? (uint32_t)atoi(argv[2]) : 1, bad = 0;
        for (uint32_t b = 1; b < 0x7F800000u; b += step) {
            float v;
            memcpy(&v, &b, 4);
            int n = wr_fmt_f32(buf, v), digits = 0, e = 0;
            buf[n] = 0;
            /* count significant digits */
            int zeros = 0;
            for (char *p = buf; *p && *p != 'e'; p++) {
                if (*p == '.') continue;
                if (*p == '0') { zeros += digits > 0; continue; }
                digits += zeros + 1;
                zeros = 0;
            }
            (void)e;
            if (strtof(buf, NULL) != v || digits > shortest_len(v)) {
                if (bad++ < 20) printf("%08x %s\n", b, buf);
            }
        }
        printf("float32: %u wrong\n", bad);
        fflush(stdout);
        return bad != 0;
    } else {
        fprintf(stderr, "unknown mode\n");
        return 2;
    }
    wr_rt_finish();
    return 0;
}
