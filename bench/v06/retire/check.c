// Internal ABI test only. Applications treat Inventory as opaque. Inspect the
// slot maps here so a correct row count cannot hide a different reuse order.
#include "inventory.h"
#include <assert.h>
#include <string.h>

typedef struct { uint32_t generation, dense, flags; } Slot;
typedef struct {
    void *columns;
    uint32_t length, capacity, id, slot_count, slot_capacity;
    Slot *slots;
    uint32_t *dense, *free_ids;
    uint32_t head, tail, free_count;
} Table;

static Table inspect(const Inventory *state) {
    Table table;
    _Static_assert(sizeof(Table) == sizeof(Inventory), "update the internal ABI fixture");
    memcpy(&table, state, sizeof(table));
    return table;
}

enum Scenario { ORDINARY, MIXED, FINAL_USE, ALL_EXHAUSTED, SINGLE_EXHAUSTED };

static void check(uint32_t count, enum Scenario scenario, uint32_t slot) {
    Inventory inventory = {0};
    stock(&inventory, count);
    Table table = inspect(&inventory);
    assert(table.length == count && !table.free_count);
    assert(table.dense[count - 1] == 1);
    uint32_t expected[257], generations[257], len = 0;
    for (uint32_t i = 0; i < count; ++i) {
        uint32_t id = table.dense[i];
        if (scenario == FINAL_USE) table.slots[id].generation = UINT32_MAX - 1;
        if (scenario == ALL_EXHAUSTED || (scenario == MIXED && i % 3 == 0) ||
            (scenario == SINGLE_EXHAUSTED && id == slot)) {
            table.slots[id].generation = UINT32_MAX;
        } else {
            expected[len++] = id;
        }
        assert(table.slots[id].dense == i);
        generations[id] = table.slots[id].generation;
    }
    clear_all(&inventory);
    table = inspect(&inventory);
    assert(table.length == 0 && table.free_count == len);
    for (uint32_t i = 0; i < count; ++i) {
        int dead = generations[i] == UINT32_MAX;
        assert(table.slots[i].generation == generations[i] + !dead);
        assert(table.slots[i].flags == (dead ? 2u : 0u));
    }
    for (uint32_t i = 0; i < len; ++i) {
        assert(table.free_ids[(table.head + i) % table.slot_capacity] == expected[i]);
    }
    refill(&inventory, len);
    table = inspect(&inventory);
    assert(table.length == len && !table.free_count);
    for (uint32_t i = 0; i < len; ++i) {
        assert(table.dense[i] == expected[i]);
        assert(table.slots[expected[i]].dense == i);
    }
    if (scenario == FINAL_USE) {
        for (uint32_t i = 0; i < count; ++i) {
            assert(table.slots[i].generation == UINT32_MAX && table.slots[i].flags == 1);
        }
        clear_all(&inventory);
        refill(&inventory, count);
        table = inspect(&inventory);
        assert(!table.length && !table.free_count);
        for (uint32_t i = 0; i < count; ++i) {
            assert(table.slots[i].generation == UINT32_MAX && table.slots[i].flags == 2);
        }
    }
    slime_inventory_destroy(&inventory);
}

int main(void) {
    for (uint32_t n = 3; n <= 257; ++n) {
        check(n, ORDINARY, 0);
        check(n, MIXED, 0);
        check(n, FINAL_USE, 0);
        check(n, ALL_EXHAUSTED, 0);
        for (uint32_t i = 0; i < n && n <= 17; ++i) check(n, SINGLE_EXHAUSTED, i);
    }
}
