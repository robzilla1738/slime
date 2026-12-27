/* Run only inside the fresh directory created by record_policy.py. */
#include "slime_runtime_record.c"
#include <assert.h>
#include <signal.h>
#include <sys/resource.h>

static void check_json(void) {
    const char bytes[] = "text\0API_KEY";
    assert(matches_deny_rule(bytes, sizeof(bytes) - 1u));
    const char *payload = "{\"password\":{\"user\":\"abc\"},\"text\":\"a\\n界\"}";
    char *out = NULL;
    size_t len = 0;
    FILE *m = open_memstream(&out, &len);
    assert(m);
    write_redacted_body_locked(m, (const uint8_t *)payload, strlen(payload), 0);
    assert(!fclose(m));
    assert(!strcmp(out, "\"{\\\"password\\\":\\\"<REDACTED>\\\",\\\"text\\\":\\\"a\\\\n界\\\"}\""));
    free(out);
}

int main(void) {
    check_json();
    char *args[] = {"probe", "--record-out", "prior.slimerun"};
    assert(unsetenv("SLIME_RECORD_POLICY") == 0);
    char *missing[] = {"probe", "--record-out", args[2], "--record-policy"};
    slime_runtime_record_init(4, missing);
    assert(!s_rec_enabled);
    char *repeated[] = {"probe", "--record-out", args[2], "--record-out", args[2]};
    slime_runtime_record_init(5, repeated);
    assert(!s_rec_enabled);
    slime_runtime_record_init(3, args);
    assert(s_rec_enabled);
    assert(parse_policy("max_bytes = 48"));
    push_frame_locked(1, strdup("{}"), 2);
    push_frame_locked(1, strdup("{}"), 2);
    assert(s_rec_complete && s_rec_bytes == 48 && s_frames_len == 2);

    s_frame_budget = 72;
    push_frame_locked(1, strdup("[1]"), 3);
    push_frame_locked(1, strdup("{}"), 2);
    assert(!s_rec_complete && s_rec_bytes == 48 && s_frames_len == 2);
    assert(s_rec_dropped_bytes == 49 && s_rec_dropped_events == 2);

    FILE *prior = fopen(args[2], "wbx");
    assert(prior && fputs("prior", prior) >= 0 && fclose(prior) == 0);
    /* Force a real short write in this process only. */
    assert(signal(SIGXFSZ, SIG_IGN) != SIG_ERR);
    struct rlimit limit = {32, 32};
    assert(setrlimit(RLIMIT_FSIZE, &limit) == 0);
    slime_runtime_record_finish(0);
    prior = fopen(args[2], "rb");
    char buf[6] = {0};
    assert(prior && fread(buf, 1, sizeof(buf), prior) == 5 && !strcmp(buf, "prior"));
    assert(!fclose(prior));
    return 0;
}
