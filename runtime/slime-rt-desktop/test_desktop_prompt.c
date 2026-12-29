/* Drive the real permission policy with a deterministic, non-interactive dialog. */
#define SDL_ShowMessageBox test_dialog
#include "slime_cap_desktop.c"
#include <assert.h>

static int shown;
static int response;
static bool dialog_ok = true;

bool SDLCALL test_dialog(const SDL_MessageBoxData *dialog, int *choice) {
    shown++;
    assert(dialog->numbuttons == 2);
    assert(dialog->buttons[0].buttonID == 0);
    assert(dialog->buttons[0].flags & SDL_MESSAGEBOX_BUTTON_RETURNKEY_DEFAULT);
    assert(dialog->buttons[0].flags & SDL_MESSAGEBOX_BUTTON_ESCAPEKEY_DEFAULT);
    assert(dialog->buttons[1].buttonID == 1);
    *choice = response;
    return dialog_ok;
}

static void *try_worker(void *unused) {
    (void)unused;
    assert(!desktop_granted());
    return NULL;
}

int main(void) {
    unsetenv("SLIME_DESKTOP_PROMPT");
    unsetenv("SLIME_GRANT_DESKTOP");
    assert(!desktop_granted());

    setenv("SLIME_DESKTOP_PROMPT", "1", 1);
    setenv("SLIME_GRANT_DESKTOP", "0", 1);
    assert(!desktop_granted());
    setenv("SLIME_GRANT_DESKTOP", "1", 1);
    assert(desktop_granted());
    unsetenv("SLIME_GRANT_DESKTOP");
    pthread_t thread;
    assert(pthread_create(&thread, NULL, try_worker, NULL) == 0);
    assert(pthread_join(thread, NULL) == 0);
    assert(shown == 0);

    response = -1;
    assert(!desktop_granted());
    response = 0;
    assert(!desktop_granted());
    response = 1;
    dialog_ok = false;
    assert(!desktop_granted());
    dialog_ok = true;
    assert(desktop_granted());
    assert(shown == 4);
    assert(getenv("SLIME_GRANT_DESKTOP") == NULL);
    puts("PASS desktop launch consent, explicit denial, worker refusal and dialog failure");
    return 0;
}
