#include <math.h>
#include <stdint.h>
#include <stdio.h>
static int32_t geom_score(double x, double y) {
    double h = hypot(x, y);
    double c = fmax(floor(h), ceil(fabs(y - x)));
    double p = pow(2.0, 3.0) + round(1.6) + trunc(-2.9);
    return (int32_t)(c + p + fmin(4.0, 9.0));
}
int main(void) { printf("%d\n", geom_score(3.0, 4.0)); return 0; }
