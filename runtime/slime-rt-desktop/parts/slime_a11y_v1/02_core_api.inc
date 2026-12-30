slime_io_err_t slime_a11y_create(slime_a11y_v1_t **out_a11y) {
    if (!out_a11y) return SLIME_IO_ERR_INVALID_INPUT;
    *out_a11y = NULL;
    slime_a11y_v1_t *a11y = (slime_a11y_v1_t *)calloc(1, sizeof(*a11y));
    if (!a11y) return SLIME_IO_ERR_NO_SPACE;
#if defined(_WIN32)
    InitializeSRWLock(&a11y->mu);
#else
    if (pthread_mutex_init(&a11y->mu, NULL) != 0) {
        free(a11y);
        return SLIME_IO_ERR_IO;
    }
    a11y->mu_init = 1;
#endif
    a11y->synthetic_root_id = 1u;
    a11y->has_single_window_root = 0;
    *out_a11y = a11y;
    return SLIME_IO_OK;
}

void slime_a11y_destroy(slime_a11y_v1_t *a11y) {
    if (!a11y) return;
#ifdef SLIME_HAS_ACCESSKIT
#if defined(__linux__)
    if (a11y->unix_adapter) {
        accesskit_unix_adapter_free(a11y->unix_adapter);
        a11y->unix_adapter = NULL;
    }
#elif defined(__APPLE__) && defined(ACCESSKIT_MACOS)
    if (a11y->macos_adapter) {
        accesskit_macos_subclassing_adapter_free(a11y->macos_adapter);
        a11y->macos_adapter = NULL;
    }
#elif defined(_WIN32)
    if (a11y->win_adapter) {
        accesskit_windows_subclassing_adapter_free(a11y->win_adapter);
        a11y->win_adapter = NULL;
    }
#endif
#endif
    free_nodes(a11y->nodes, a11y->count);
    free(a11y->window_title);
#if !defined(_WIN32)
    if (a11y->mu_init) {
        pthread_mutex_destroy(&a11y->mu);
        a11y->mu_init = 0;
    }
#endif
    free(a11y);
}

slime_io_err_t slime_a11y_commit(
    slime_a11y_v1_t *a11y,
    const slime_desktop_a11y_node_t *nodes,
    size_t count,
    uint64_t focus_id)
{
    if (!a11y) return SLIME_IO_ERR_INVALID_INPUT;
    if (count > 0 && !nodes) {
        a11y_lock(a11y);
        a11y_set_err(a11y, "a11y commit received NULL nodes with non-zero count");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_INVALID_INPUT;
    }

    slime_a11y_owned_node_t *owned = NULL;
    if (count > 0) {
        owned = (slime_a11y_owned_node_t *)calloc(count, sizeof(*owned));
        if (!owned) return SLIME_IO_ERR_NO_SPACE;
    }

    uint64_t max_id = 0;
    size_t top_level_count = 0;
    int top_level_is_window = 0;
    char err_buf[SLIME_A11Y_ERR_CAP];
    err_buf[0] = '\0';

    for (size_t i = 0; i < count; i++) {
        const slime_desktop_a11y_node_t *src = &nodes[i];
        if (src->id == 0) {
            snprintf(err_buf, sizeof(err_buf), "a11y node[%zu] has reserved id 0", i);
            goto fail;
        }
        if (!valid_role(src->role)) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu has invalid role %u",
                     (unsigned long long)src->id, src->role);
            goto fail;
        }
        if (!src->name) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu (role %u) is missing required name",
                     (unsigned long long)src->id, src->role);
            goto fail;
        }
        size_t name_len = strlen(src->name);
        if (name_len == 0 || is_blank_utf8(src->name, name_len)) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu (role %u) has empty or blank name",
                     (unsigned long long)src->id, src->role);
            goto fail;
        }
        if (!is_valid_utf8(src->name, name_len)) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu has invalid UTF-8 name",
                     (unsigned long long)src->id);
            goto fail;
        }
        size_t value_len = src->value ? strlen(src->value) : 0u;
        if (src->value && !is_valid_utf8(src->value, value_len)) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu has invalid UTF-8 value",
                     (unsigned long long)src->id);
            goto fail;
        }
        if (!isfinite(src->x) || !isfinite(src->y) || !isfinite(src->w) || !isfinite(src->h) ||
            src->w < 0.0f || src->h < 0.0f) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu has invalid bounds",
                     (unsigned long long)src->id);
            goto fail;
        }
        for (size_t j = 0; j < i; j++) {
            if (owned[j].id == src->id) {
                snprintf(err_buf, sizeof(err_buf), "duplicate a11y node id %llu",
                         (unsigned long long)src->id);
                goto fail;
            }
        }
        if (src->id > max_id) max_id = src->id;
        if (src->parent_id == 0) {
            top_level_count++;
            top_level_is_window = (src->role == SLIME_DESKTOP_ROLE_WINDOW);
        }

        owned[i].id = src->id;
        owned[i].parent_id = src->parent_id;
        owned[i].role = src->role;
        owned[i].flags = src->flags;
        owned[i].name = dup_bytes(src->name, name_len);
        owned[i].name_len = name_len;
        if (!owned[i].name) {
            free_nodes(owned, count);
            return SLIME_IO_ERR_NO_SPACE;
        }
        if (src->value) {
            owned[i].value = dup_bytes(src->value, value_len);
            owned[i].value_len = value_len;
            if (!owned[i].value) {
                free_nodes(owned, count);
                return SLIME_IO_ERR_NO_SPACE;
            }
        }
        owned[i].x = src->x;
        owned[i].y = src->y;
        owned[i].w = src->w;
        owned[i].h = src->h;
        owned[i].text_sel_start = src->text_sel_start;
        owned[i].text_sel_end = src->text_sel_end;
    }

    int focus_found = (focus_id == 0);
    for (size_t i = 0; i < count; i++) {
        if (owned[i].id == focus_id) focus_found = 1;
        uint64_t pid = owned[i].parent_id;
        if (pid != 0) {
            if (pid == owned[i].id) {
                snprintf(err_buf, sizeof(err_buf), "a11y node %llu cannot parent itself",
                         (unsigned long long)owned[i].id);
                goto fail;
            }
            int found = 0;
            for (size_t j = 0; j < count; j++) {
                if (owned[j].id == pid) {
                    found = 1;
                    break;
                }
            }
            if (!found) {
                snprintf(err_buf, sizeof(err_buf), "a11y node %llu references missing parent %llu",
                         (unsigned long long)owned[i].id, (unsigned long long)pid);
                goto fail;
            }
            /* Walk ancestor chain bounded by count to reject cycles. */
            uint64_t cur = pid;
            size_t hops = 0;
            while (cur != 0) {
                if (cur == owned[i].id || ++hops > count) {
                    snprintf(err_buf, sizeof(err_buf), "a11y parent cycle detected at node %llu",
                             (unsigned long long)owned[i].id);
                    goto fail;
                }
                uint64_t next = 0;
                for (size_t j = 0; j < count; j++) {
                    if (owned[j].id == cur) { next = owned[j].parent_id; break; }
                }
                cur = next;
            }
        }
    }
    if (!focus_found) {
        snprintf(err_buf, sizeof(err_buf), "a11y focus_id %llu not found in committed tree",
                 (unsigned long long)focus_id);
        goto fail;
    }

    int single_window_root = (top_level_count == 1 && top_level_is_window);
    uint64_t synth_id = 1u;
    if (!single_window_root) {
        if (max_id < UINT64_MAX) {
            synth_id = max_id + 1u;
        } else {
            /* Fall back to finding any unused positive ID. */
            uint64_t candidate = 1u;
            for (;;) {
                int used = 0;
                for (size_t i = 0; i < count; i++) {
                    if (owned[i].id == candidate) { used = 1; break; }
                }
                if (!used) { synth_id = candidate; break; }
                candidate++;
            }
        }
    }

    a11y_lock(a11y);
    slime_a11y_owned_node_t *old_nodes = a11y->nodes;
    size_t old_count = a11y->count;
    a11y->nodes = owned;
    a11y->count = count;
    a11y->focus_id = focus_id;
    a11y->has_single_window_root = single_window_root;
    a11y->synthetic_root_id = synth_id;
    a11y_set_err(a11y, NULL);
    a11y_unlock(a11y);

    free_nodes(old_nodes, old_count);
    push_platform_update(a11y);
    return SLIME_IO_OK;

fail:
    free_nodes(owned, count);
    a11y_lock(a11y);
    a11y_set_err(a11y, err_buf);
    a11y_unlock(a11y);
    return SLIME_IO_ERR_INVALID_INPUT;
}

