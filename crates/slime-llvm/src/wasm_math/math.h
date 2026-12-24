#pragma once
typedef double double_t;
typedef float float_t;
#define fabs __builtin_fabs
#define INFINITY __builtin_inff()
#define fabsf __builtin_fabsf
#define floor __builtin_floor
#define isnan __builtin_isnan
double atan(double);
float atanf(float);
double scalbn(double, int);
#define M_PI_2 0x1.921fb54442d18p+0
