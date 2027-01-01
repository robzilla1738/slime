#include <stdlib.h>
#include <stdio.h>
#include <string.h>
int main(int count, char **values) {
    ++values;
    --count;
    if (count > 0 && strcmp(values[0], "--label") == 0) {
        ++values;
        --count;
    }
    if (count > 1) {
        int n = atoi(values[1]);
        printf("{%s} %d%%\n", values[0], n);
    } else {
        printf("empty\n");
    }
    return 0;
}
