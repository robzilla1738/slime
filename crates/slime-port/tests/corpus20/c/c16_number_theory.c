#include <stdint.h>
#include <stdio.h>
static uint64_t gcd(uint64_t a, uint64_t b) {
    while (b != 0ULL) {
        uint64_t t = a % b;
        a = b;
        b = t;
    }
    return a;
}
static int32_t is_prime(uint64_t n) {
    if (n < 2ULL) return 0;
    for (uint64_t d = 2ULL; d * d <= n; d++) {
        if (n % d == 0ULL) return 0;
    }
    return 1;
}
static uint64_t mod_pow(uint64_t base, uint64_t exp, uint64_t mod) {
    uint64_t res = 1ULL % mod;
    base %= mod;
    while (exp > 0ULL) {
        if ((exp & 1ULL) != 0ULL) res = (res * base) % mod;
        base = (base * base) % mod;
        exp >>= 1u;
    }
    return res;
}
int main(void) {
    printf("%llu,%d,%llu\n", gcd(84ULL, 36ULL), is_prime(97ULL), mod_pow(3ULL, 13ULL, 1000ULL));
    return 0;
}
