/* See windows.h. Most of these functions are in ucrtbase.dll, which only the full variant loads. */
#ifndef WEAR_WINDOWS_MATH_H
#define WEAR_WINDOWS_MATH_H

#define INFINITY __builtin_inff()
#define isfinite(x) __builtin_isfinite(x)
double floor(double x);
double ceil(double x);
double sqrt(double x); /* always an instruction */
static inline double fmin(double x, double y) { return x < y || y != y ? x : y; }
static inline double fmax(double x, double y) { return x > y || y != y ? x : y; }

double sin(double x);
double cos(double x);
double tan(double x);
double asin(double x);
double acos(double x);
double atan(double x);
double atan2(double y, double x);
double sinh(double x);
double cosh(double x);
double tanh(double x);
double exp(double x);
double log(double x);
double log2(double x);
double log10(double x);
double pow(double x, double y);

#endif
