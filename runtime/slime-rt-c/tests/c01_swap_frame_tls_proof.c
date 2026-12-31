/* C01 PR-4 proof test covering slime_rt_swap_frame_tls (core_tcb). */
#include "../slime_rt.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>

extern void slime_rt_swap_frame_tls(void **save_to, void **load_from);

int main(void) {
    void *saved_a = NULL;
    void *empty = NULL;

    /* Push 2 frames on logical context A and swap out to empty context B. */
    uint32_t d0 = slime_frame_push(11u);
    assert(d0 == 0u);
    slime_frame_set_site(d0, 101u);
    uint32_t d1 = slime_frame_push(22u);
    assert(d1 == 1u);
    slime_frame_set_site(d1, 202u);

    slime_rt_swap_frame_tls(&saved_a, &empty);
    assert(saved_a != NULL);
    /* Context B starts empty (depth 0). */
    assert(slime_frame_push(33u) == 0u);

    /* Swap B out and restore A; next push must resume at depth 2. */
    void *saved_b = NULL;
    slime_rt_swap_frame_tls(&saved_b, &saved_a);
    assert(saved_b != NULL);
    uint32_t d2 = slime_frame_push(44u);
    assert(d2 == 2u);
    slime_frame_restore(d2);
    slime_frame_restore(d1);
    slime_frame_restore(d0);

    /* save_to==NULL frees saved_b without overwriting current TLS state. */
    slime_rt_swap_frame_tls(NULL, &saved_b);
    assert(saved_b == NULL);
    slime_rt_swap_frame_tls(NULL, &saved_a);
    assert(saved_a == NULL);
    /* Verify freeing NULL is a safe no-op. */
    slime_rt_swap_frame_tls(NULL, &empty);
    printf("ALL c01_swap_frame_tls_proof checks passed.\n");
    return 0;
}
