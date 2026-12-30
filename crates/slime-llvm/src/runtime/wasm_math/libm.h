#pragma once
#include <features.h>
#include <math.h>
#include <stdint.h>

#define WANT_ROUNDING 0
#define TOINT_INTRINSICS 0
#define predict_false(x) __builtin_expect(!!(x), 0)
#define issignaling_inline(x) 0
#define issignalingf_inline(x) 0
#define asuint(x) ((union {float f; uint32_t i;}){.f=(x)}.i)
#define asfloat(x) ((union {float f; uint32_t i;}){.i=(x)}.f)
#define asuint64(x) ((union {double f; uint64_t i;}){.f=(x)}.i)
#define asdouble(x) ((union {double f; uint64_t i;}){.i=(x)}.f)
#define eval_as_double(x) ((double)(x))
#define eval_as_float(x) ((float)(x))
#define fp_barrier(x) (x)
#define fp_barrierf(x) (x)
#define fp_force_eval(x) ((void)(x))
#define __math_invalid(x) __builtin_nan("")
#define __math_invalidf(x) __builtin_nanf("")
#define __math_oflow(sign) ((sign) ? -__builtin_inf() : __builtin_inf())
#define __math_oflowf(sign) ((sign) ? -__builtin_inff() : __builtin_inff())
#define __math_uflow(sign) ((sign) ? -0.0 : 0.0)
#define __math_uflowf(sign) ((sign) ? -0.0f : 0.0f)

#include <float.h>
#define __math_divzero(sign) __math_oflow(sign)
#define __math_divzerof(sign) __math_oflowf(sign)
#define FORCE_EVAL(x) ((void)(x))
#define GET_HIGH_WORD(hi,d) ((hi) = asuint64(d) >> 32)
#define GET_FLOAT_WORD(w,d) ((w) = asuint(d))
#define SET_LOW_WORD(d,lo) ((d) = asdouble((asuint64(d) & 0xffffffff00000000ULL) | (uint32_t)(lo)))
#define EXTRACT_WORDS(hi,lo,d) do { uint64_t bits = asuint64(d); (hi) = bits >> 32; (lo) = (uint32_t)bits; } while (0)
hidden int __rem_pio2_large(double*,double*,int,int,int);
hidden int __rem_pio2(double,double*);
hidden int __rem_pio2f(float,double*);
hidden double __tan(double,double,int);
hidden float __tandf(double,int);
hidden double __sin(double,double,int);
hidden double __cos(double,double);
hidden float __sindf(double);
hidden float __cosdf(double);
