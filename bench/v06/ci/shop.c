// Independent consumer of Slime's generated C API. Each exit names a failed check.
#include "slime_shop.h"

int main(void) {
    Balance state = {0};
    shop_open(&state);
    if (state.stock != 10 || state.ledger != 0 || state.reserved != 0) return 1;
    if (shop_apply(1, 101, 3, 0, 0, &state) != 201 ||
        state.stock != 7 || state.ledger != 4500) return 2;
    if (shop_apply(2, 101, 2, 0, 0, &state) != 201 ||
        state.stock != 5 || state.ledger != 7500) return 3;
    if (shop_apply(1, 101, 3, 101, 3, &state) != 200 ||
        state.stock != 5 || state.ledger != 7500) return 4;
    if (shop_apply(1, 101, 2, 101, 3, &state) != 409) return 5;
    if (shop_apply(1, 102, 3, 101, 3, &state) != 409) return 6;
    return 0;
}
