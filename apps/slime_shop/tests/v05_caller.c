// Compile against either the v0.5 or the current generated slime_shop.h.
#include "slime_shop.h"
#include <assert.h>
#include <stddef.h>

_Static_assert(sizeof(Shop) == 40, "v0.5 Shop size");
_Static_assert(offsetof(Shop, last_req_id) == 24, "v0.5 Shop.last_req_id");
_Static_assert(offsetof(Shop, ledger_cents) == 32, "v0.5 Shop.ledger_cents");
_Static_assert(sizeof(HttpOutcome) == 24, "v0.5 HttpOutcome size");
_Static_assert(offsetof(HttpOutcome, amount_cents) == 8, "v0.5 amount");
_Static_assert(offsetof(HttpOutcome, cancelled) == 16, "v0.5 cancellation flag");

int main(void) {
    Shop shop = {.item = {.sku = 101, .stock = 10, .price_cents = 1500}};
    HttpOutcome out = handle_checkout(&shop, 1, 101, 3, 0, (Reply){1});
    assert(out.status == 200 && out.amount_cents == 4500 && !out.cancelled);
    assert(shop.item.stock == 7 && shop.last_req_id == 1 && shop.ledger_cents == 4500);
    out = handle_checkout(&shop, 1, 101, 3, 0, (Reply){1});
    assert(out.status == 409 && !out.amount_cents && !out.cancelled);
    out = handle_checkout(&shop, 2, 101, 3, 1, (Reply){2});
    assert(out.status == 503 && out.cancelled);
    assert(shop.item.stock == 7 && !shop.item.reserved && shop.ledger_cents == 4500);
    assert(run_checkout_demo() == 4500 && remaining_after_debit(2, 5) == 2);
}
