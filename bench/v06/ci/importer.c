// Independent consumer of Slime's generated C API. Check both decisions and totals.
#include "slime_importer.h"

int main(void) {
    StreamSummary s = {0};
    slime_importer_summary_init(&s);
    if (slime_importer_apply_row(&s, 70, 500, 0, 0) != 1) return 1;
    if (slime_importer_apply_row(&s, 71, 1275, 1, 1250) != 4) return 2;
    if (slime_importer_apply_row(&s, 72, 900, 1, 900) != 2) return 3;
    if (slime_importer_apply_row(&s, 73, -50, 0, 0) != 3) return 4;
    if (s.total_cents != 500 || s.legacy_cents_delta != -25 || s.policy_changes != 1 ||
        s.total_overflowed || s.delta_overflowed || s.records_total != 4 ||
        s.inserted != 1 || s.unchanged != 1 || s.rejected_negative != 1 ||
        s.review_conflicts != 1) return 5;
    if (slime_importer_run_fixture(&s) != 1) return 6;
    return 0;
}
