
int slime_chan_try_send_owned(slime_chan_t *chan, const void *item, void *out_rejected) {
    if (!chan || !item) {
        return -1;
    }
    slime_task_id_t wake_recv = 0;
    st_wakes_t skipped_wakes = {0};
    uint64_t seq = 0;
    SLIME_REC_TLS_FLUSH();
    st_mutex_lock(&chan->mu);
    if (chan->closed) {
        chan->rejected_closed_total++;
        st_mutex_unlock(&chan->mu);
        if (out_rejected) {
            memcpy(out_rejected, item, chan->elem_size);
        }
        return -1;
    }
    if (chan->cap == 0) {
        st_blk_node_t *br = blk_pop_live_recv_locked(chan, &skipped_wakes);
        if (br) {
            memcpy(br->dst, item, chan->elem_size);
            br->done = true;
            slime_task_id_t btid = br->tid;
            seq = ++chan->seq;
            chan->sent_total++;
            chan->recv_total++;
            if (btid == 0) {
                chan_notify_locked(chan);
            }
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (btid != 0) {
                wake_task(chan->pool, btid);
            }
            return 1;
        }
        st_mutex_lock(&chan->pool->mu);
        slime_task_id_t rtid = first_live_recv_waiter_locked(chan);
        if (rtid == 0) {
            chan->rejected_full_total++;
            st_mutex_unlock(&chan->pool->mu);
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return 0;
        }
        deliver_handoff_locked(chan, rtid, item);
        seq = ++chan->seq;
        chan->sent_total++;
        wake_recv = rtid;
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
    } else {
        if (chan->len == 0 && chan->blk_recv_head) {
            st_blk_node_t *br = blk_pop_live_recv_locked(chan, &skipped_wakes);
            if (br) {
                memcpy(br->dst, item, chan->elem_size);
                br->done = true;
                slime_task_id_t btid = br->tid;
                seq = ++chan->seq;
                chan->sent_total++;
                chan->recv_total++;
                if (btid == 0) {
                    chan_notify_locked(chan);
                }
                st_mutex_unlock(&chan->mu);
                publish_wakes(&skipped_wakes, chan->pool);
                if (btid != 0) {
                    wake_task(chan->pool, btid);
                }
                return 1;
            }
        }
        if (chan->len >= chan->cap) {
            chan->rejected_full_total++;
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return 0;
        }
        size_t tail = (chan->head + chan->len) % chan->cap;
        memcpy(chan->buf + tail * chan->elem_size, item, chan->elem_size);
        chan->len++;
        note_peak_len(chan);
        seq = ++chan->seq;
        chan->sent_total++;
        chan_notify_locked(chan);
        chan_signal_wake_locked(chan);
        st_mutex_lock(&chan->pool->mu);
        wake_recv = pop_live_recv_waiter_locked(chan);
        st_mutex_unlock(&chan->pool->mu);
        st_mutex_unlock(&chan->mu);
    }
    publish_wakes(&skipped_wakes, chan->pool);

    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_CHAN_SEND;
    ev.task_id = 0;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = seq;
    ev.label = chan->label;
    emit_event(chan->pool, ev);
    if (wake_recv != 0) {
        wake_task(chan->pool, wake_recv);
    }
    return 1;
}

int slime_chan_try_send(slime_chan_t *chan, const void *item) {
    return slime_chan_try_send_owned(chan, item, NULL);
}

int slime_chan_recv_state(slime_chan_t *chan, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }
    slime_task_id_t wake_sender = 0;
    st_wakes_t skipped_wakes = {0};
    uint64_t rseq = 0;
    uint64_t sseq = 0;
    st_mutex_lock(&chan->mu);
    if (chan->len == 0) {
        if (chan->cap == 0 && chan->blk_send_head) {
            st_blk_node_t *bs = blk_pop_live_send_locked(chan, &skipped_wakes);
            if (bs) {
                memcpy(out_item, bs->src, chan->elem_size);
                bs->done = true;
                slime_task_id_t btid = bs->tid;
                chan->sent_total++;
                chan->recv_total++;
                if (btid == 0) {
                    chan_notify_locked(chan);
                }
                st_mutex_unlock(&chan->mu);
                publish_wakes(&skipped_wakes, chan->pool);
                if (btid != 0) {
                    wake_task(chan->pool, btid);
                }
                return 1;
            }
        }
        if (chan->cap == 0 && chan->sw_len > 0) {
            st_mutex_lock(&chan->pool->mu);
            slime_task_id_t stid = 0;
            uint8_t *sitem = NULL;
            while (pop_send_waiter_head_locked(chan, &stid, &sitem)) {
                st_task_entry_t *se = slot_get_locked(chan->pool, stid);
                if (se && se->waiting_chan == chan) {
                    se->waiting_chan = NULL;
                }
                wg_clear_wait_locked(chan->pool, stid);
                if (task_is_cancelled_or_done_locked(chan->pool, stid)) {
                    record_send_res_locked(chan, stid, -3, sitem);
                    continue;
                }
                memcpy(out_item, sitem, chan->elem_size);
                free(sitem);
                sseq = ++chan->seq;
                rseq = ++chan->seq;
                chan->sent_total++;
                chan->recv_total++;
                wake_sender = stid;
                record_send_res_locked(chan, wake_sender, 1, NULL);
                st_mutex_unlock(&chan->pool->mu);
                st_mutex_unlock(&chan->mu);
                publish_wakes(&skipped_wakes, chan->pool);
                goto recv_done;
            }
            st_mutex_unlock(&chan->pool->mu);
        }
        int rc = chan->closed ? -1 : 0;
        st_mutex_unlock(&chan->mu);
        publish_wakes(&skipped_wakes, chan->pool);
        return rc;
    }
    memcpy(out_item, chan->buf + chan->head * chan->elem_size, chan->elem_size);
    chan->head = (chan->head + 1) % chan->cap;
    chan->len--;
    chan_notify_locked(chan);
    rseq = ++chan->seq;
    chan->recv_total++;
    if (chan->blk_send_head) {
        st_blk_node_t *bs = blk_pop_live_send_locked(chan, &skipped_wakes);
        if (bs) {
            size_t tail = (chan->head + chan->len) % chan->cap;
            memcpy(chan->buf + tail * chan->elem_size, bs->src, chan->elem_size);
            chan->len++;
            note_peak_len(chan);
            sseq = ++chan->seq;
            chan->sent_total++;
            bs->done = true;
            wake_sender = bs->tid;
            if (wake_sender == 0) {
                chan_notify_locked(chan);
            }
            chan_signal_wake_locked(chan);
            slime_task_id_t wake_next_recv = chan->blk_recv_head ? chan->blk_recv_head->tid : 0;
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (wake_next_recv != 0) {
                wake_task(chan->pool, wake_next_recv);
            }
            goto recv_done;
        }
    }
    st_mutex_lock(&chan->pool->mu);
    {
        slime_task_id_t stid = 0;
        uint8_t *sitem = NULL;
        while (pop_send_waiter_head_locked(chan, &stid, &sitem)) {
            st_task_entry_t *se = slot_get_locked(chan->pool, stid);
            if (se && se->waiting_chan == chan) {
                se->waiting_chan = NULL;
            }
            wg_clear_wait_locked(chan->pool, stid);
            if (task_is_cancelled_or_done_locked(chan->pool, stid)) {
                record_send_res_locked(chan, stid, -3, sitem);
                continue;
            }
            size_t tail = (chan->head + chan->len) % chan->cap;
            memcpy(chan->buf + tail * chan->elem_size, sitem, chan->elem_size);
            free(sitem);
            chan->len++;
            note_peak_len(chan);
            sseq = ++chan->seq;
            chan->sent_total++;
            wake_sender = stid;
            record_send_res_locked(chan, wake_sender, 1, NULL);
            chan_signal_wake_locked(chan);
            break;
        }
    }
    st_mutex_unlock(&chan->pool->mu);
    st_mutex_unlock(&chan->mu);
    publish_wakes(&skipped_wakes, chan->pool);

recv_done: {
    slime_runtime_event_t ev;
    if (wake_sender != 0) {
        ev.kind = SLIME_EV_CHAN_SEND;
        ev.task_id = wake_sender;
        ev.sync_id = chan->id;
        ev.resource_slot = 0;
        ev.seq = sseq;
        ev.label = chan->label;
        emit_event(chan->pool, ev);
    }
    ev.kind = SLIME_EV_CHAN_RECV;
    ev.task_id = 0;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = rseq;
    ev.label = chan->label;
    emit_event(chan->pool, ev);
    if (wake_sender != 0) {
        wake_task(chan->pool, wake_sender);
    }
    return 1;
}
}

int slime_chan_try_recv(slime_chan_t *chan, void *out_item) {
    return slime_chan_recv_state(chan, out_item);
}

bool slime_chan_cancel_send_waiter(slime_chan_t *chan, slime_task_id_t task_id, void *out_rejected) {
    if (!chan) {
        return false;
    }
    uint8_t *removed = NULL;
    st_mutex_lock(&chan->mu);
    uint32_t sidx = st_id_map_get(&chan->sw_map, task_id);
    if (sidx != UINT32_MAX) {
        removed = chan->send_waiters[sidx].item;
        sw_unlink_node_locked(chan, sidx);
        st_mutex_lock(&chan->pool->mu);
        st_task_entry_t *se = slot_get_locked(chan->pool, task_id);
        if (se && se->waiting_chan == chan) {
            se->waiting_chan = NULL;
        }
        wg_clear_wait_locked(chan->pool, task_id);
        st_mutex_unlock(&chan->pool->mu);
    }
    st_mutex_unlock(&chan->mu);
    if (!removed) {
        return false;
    }
    if (out_rejected) {
        memcpy(out_rejected, removed, chan->elem_size);
    }
    free(removed);
    return true;
}

bool slime_chan_cancel_recv_waiter(slime_chan_t *chan, slime_task_id_t task_id, void *out_item) {
    if (!chan) {
        return false;
    }
    st_mutex_lock(&chan->mu);
    remove_recv_locked(chan, task_id);
    (void)take_recv_timed_out_locked(chan, task_id);
    st_mutex_lock(&chan->pool->mu);
    st_task_entry_t *re = slot_get_locked(chan->pool, task_id);
    if (re && re->waiting_chan == chan) {
        re->waiting_chan = NULL;
    }
    wg_clear_wait_locked(chan->pool, task_id);
    st_mutex_unlock(&chan->pool->mu);
    uint8_t *handoff = take_recv_handoff_locked(chan, task_id);
    st_mutex_unlock(&chan->mu);
    if (!handoff) {
        return false;
    }
    if (out_item) {
        memcpy(out_item, handoff, chan->elem_size);
    }
    free(handoff);
    return true;
}

static void finish_poll_wait_locked(slime_chan_t *chan, slime_task_id_t tid, st_wakes_t *wakes) {
    st_task_entry_t *e = slot_get_locked(chan->pool, tid);
    if (e && e->waiting_chan == chan) e->waiting_chan = NULL;
    wg_clear_wait_locked(chan->pool, tid);
    stage_wake_locked(wakes, chan->pool, tid);
}

static size_t chan_expire_waiters_and_min(slime_chan_t *chan, uint64_t now_ns, uint64_t *out_min_deadline) {
    if (!chan) {
        if (out_min_deadline) *out_min_deadline = UINT64_MAX;
        return 0;
    }
    st_wakes_t wakes = {0};
    size_t expired = 0;
    uint64_t min_dl = UINT64_MAX;
    st_mutex_lock(&chan->mu);
    while (chan->sw_heap_len > 0u) {
        uint32_t sidx = chan->sw_heap[0];
        if (chan->send_waiters[sidx].deadline_ns > now_ns) break;
        slime_task_id_t tid = chan->send_waiters[sidx].task_id;
        uint8_t *item = chan->send_waiters[sidx].item;
        sw_unlink_node_locked(chan, sidx);
        record_send_res_locked(chan, tid, -2, item);
        st_mutex_lock(&chan->pool->mu);
        finish_poll_wait_locked(chan, tid, &wakes);
        st_mutex_unlock(&chan->pool->mu);
        expired++;
    }
    if (chan->sw_heap_len > 0u) {
        uint64_t dl = chan->send_waiters[chan->sw_heap[0]].deadline_ns;
        if (dl < min_dl) min_dl = dl;
    }
    while (chan->rw_heap_len > 0u) {
        uint32_t ridx = chan->rw_heap[0];
        if (chan->recv_waiters[ridx].deadline_ns > now_ns) break;
        slime_task_id_t tid = chan->recv_waiters[ridx].task_id;
        remove_recv_idx_locked(chan, ridx);
        record_recv_timed_out_locked(chan, tid);
        st_mutex_lock(&chan->pool->mu);
        finish_poll_wait_locked(chan, tid, &wakes);
        st_mutex_unlock(&chan->pool->mu);
        expired++;
    }
    if (chan->rw_heap_len > 0u) {
        uint64_t dl = chan->recv_waiters[chan->rw_heap[0]].deadline_ns;
        if (dl < min_dl) min_dl = dl;
    }
    if (chan->blk_timed_count > 0u) {
        for (st_blk_node_t *n = chan->blk_send_head; n; ) {
            st_blk_node_t *next = n->next;
            if (n->has_deadline && now_ns >= n->deadline_ns) {
                slime_task_id_t tid = n->tid;
                blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count, n);
                n->timed_out = true;
                if (tid == 0) {
                    chan_notify_locked(chan);
                } else {
                    st_mutex_lock(&chan->pool->mu);
                    stage_wake_locked(&wakes, chan->pool, tid);
                    st_mutex_unlock(&chan->pool->mu);
                    expired++;
                }
            } else if (n->tid != 0 && n->has_deadline && n->deadline_ns < min_dl) {
                min_dl = n->deadline_ns;
            }
            n = next;
        }
        for (st_blk_node_t *n = chan->blk_recv_head; n; ) {
            st_blk_node_t *next = n->next;
            if (n->has_deadline && now_ns >= n->deadline_ns) {
                slime_task_id_t tid = n->tid;
                blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, n);
                n->timed_out = true;
                if (tid == 0) {
                    chan_notify_locked(chan);
                } else {
                    st_mutex_lock(&chan->pool->mu);
                    stage_wake_locked(&wakes, chan->pool, tid);
                    st_mutex_unlock(&chan->pool->mu);
                    expired++;
                }
            } else if (n->tid != 0 && n->has_deadline && n->deadline_ns < min_dl) {
                min_dl = n->deadline_ns;
            }
            n = next;
        }
    }
    chan_set_earliest_locked(chan, min_dl);
    st_mutex_unlock(&chan->mu);
    publish_wakes(&wakes, chan->pool);
    if (out_min_deadline) *out_min_deadline = min_dl;
    return expired;
}

size_t slime_chan_expire_waiters(slime_chan_t *chan, uint64_t now_ns) {
    return chan_expire_waiters_and_min(chan, now_ns, NULL);
}

void slime_chan_get_stats(slime_chan_t *chan, slime_chan_stats_t *out_stats) {
    if (!chan || !out_stats) {
        return;
    }
    st_mutex_lock(&chan->mu);
    out_stats->len = chan->len;
    out_stats->cap = chan->cap;
    out_stats->closed = chan->closed;
    out_stats->send_waiters = chan->sw_len + chan->blk_send_len;
    out_stats->recv_waiters = chan->rw_len + chan->blk_recv_len;
    out_stats->peak_len = chan->peak_len;
    out_stats->peak_send_waiters = chan->peak_send_waiters;
    out_stats->peak_recv_waiters = chan->peak_recv_waiters;
    out_stats->sent_total = chan->sent_total;
    out_stats->recv_total = chan->recv_total;
    out_stats->rejected_full_total = chan->rejected_full_total;
    out_stats->rejected_closed_total = chan->rejected_closed_total;
    st_mutex_unlock(&chan->mu);
}

int slime_chan_recv_wait_blocking(slime_chan_t *chan, uint64_t deadline_ns, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }
#if ST_HAS_FIBERS
    st_fiber_t *fib = st_get_cur_fiber();
#endif
    for (;;) {
    recv_retry: ;
        slime_task_id_t wake_sender = 0;
        st_wakes_t skipped_wakes = {0};
        SLIME_REC_TLS_FLUSH();
        st_mutex_lock(&chan->mu);
        if (chan->len > 0) {
            memcpy(out_item, chan->buf + chan->head * chan->elem_size, chan->elem_size);
            chan->head = (chan->head + 1) % chan->cap;
            chan->len--;
            chan->seq++;
            chan->recv_total++;
            if (chan->blk_send_head) {
                st_blk_node_t *bs = blk_pop_live_send_locked(chan, &skipped_wakes);
                if (bs) {
                    size_t tail = (chan->head + chan->len) % chan->cap;
                    memcpy(chan->buf + tail * chan->elem_size, bs->src, chan->elem_size);
                    chan->len++;
                    note_peak_len(chan);
                    chan->seq++;
                    chan->sent_total++;
                    bs->done = true;
                    wake_sender = bs->tid;
                    slime_task_id_t wake_next_recv = chan->blk_recv_head ? chan->blk_recv_head->tid : 0;
                    if (wake_sender == 0 || (chan->blk_recv_head && wake_next_recv == 0)) {
                        chan_notify_locked(chan);
                    }
                    chan_signal_wake_locked(chan);
                    st_mutex_unlock(&chan->mu);
                    publish_wakes(&skipped_wakes, chan->pool);
                    if (wake_sender != 0) {
                        wake_task(chan->pool, wake_sender);
                    }
                    if (wake_next_recv != 0) {
                        wake_task(chan->pool, wake_next_recv);
                    }
                    return 1;
                }
            }
            chan_notify_locked(chan);
            st_mutex_lock(&chan->pool->mu);
            while (chan->sw_len > 0) {
                st_chan_sender_t s = chan->send_waiters[0];
                memmove(chan->send_waiters, chan->send_waiters + 1, (chan->sw_len - 1) * sizeof(st_chan_sender_t));
                chan->sw_len--;
                st_task_entry_t *se = slot_get_locked(chan->pool, s.task_id);
                if (se && se->waiting_chan == chan) {
                    se->waiting_chan = NULL;
                }
                wg_clear_wait_locked(chan->pool, s.task_id);
                if (task_is_cancelled_or_done_locked(chan->pool, s.task_id)) {
                    record_send_res_locked(chan, s.task_id, -3, s.item);
                    continue;
                }
                size_t tail = (chan->head + chan->len) % chan->cap;
                memcpy(chan->buf + tail * chan->elem_size, s.item, chan->elem_size);
                free(s.item);
                chan->len++;
                note_peak_len(chan);
                chan->seq++;
                chan->sent_total++;
                wake_sender = s.task_id;
                record_send_res_locked(chan, wake_sender, 1, NULL);
                break;
            }
            slime_task_id_t wake_next_recv = (wake_sender != 0 && chan->blk_recv_head) ? chan->blk_recv_head->tid : 0;
            bool notify_waiters = (wake_sender != 0 && chan->blk_recv_head && wake_next_recv == 0);
            st_mutex_unlock(&chan->pool->mu);
            if (notify_waiters) {
                chan_notify_locked(chan);
            }
            if (wake_sender != 0) {
                chan_signal_wake_locked(chan);
            }
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            if (wake_sender != 0) {
                wake_task(chan->pool, wake_sender);
            }
            if (wake_next_recv != 0) {
                wake_task(chan->pool, wake_next_recv);
            }
            return 1;
        }
        if (chan->cap == 0 && chan->blk_send_head) {
            st_blk_node_t *bs = blk_pop_live_send_locked(chan, &skipped_wakes);
            if (bs) {
                memcpy(out_item, bs->src, chan->elem_size);
                bs->done = true;
                wake_sender = bs->tid;
                chan->sent_total++;
                chan->recv_total++;
                if (wake_sender == 0) {
                    chan_notify_locked(chan);
                }
                st_mutex_unlock(&chan->mu);
                publish_wakes(&skipped_wakes, chan->pool);
                if (wake_sender != 0) {
                    wake_task(chan->pool, wake_sender);
                }
                return 1;
            }
        }
        if (skipped_wakes.first) {
            st_mutex_unlock(&chan->mu);
            publish_wakes(&skipped_wakes, chan->pool);
            continue;
        }
        if (chan->cap == 0 && chan->sw_len > 0) {
            st_mutex_unlock(&chan->mu);
            int rc = slime_chan_recv_state(chan, out_item);
            if (rc != 0) {
                return rc;
            }
            continue;
        }
        if (chan->closed) {
            st_mutex_unlock(&chan->mu);
            return -1;
        }
#if ST_HAS_FIBERS
        if (fib && fib->frame->cancelled) {
            st_mutex_unlock(&chan->mu);
            return -3;
        }
#endif
        uint64_t now = slime_monotonic_now_ns();
        if (now >= deadline_ns) {
            st_mutex_unlock(&chan->mu);
            return -2;
        }
        st_blk_node_t node;
        memset(&node, 0, sizeof(node));
        node.dst = out_item;
        node.deadline_ns = deadline_ns;
        node.has_deadline = (deadline_ns != UINT64_MAX);
#if ST_HAS_FIBERS
        if (fib) {
            node.tid = fib->tid;
            blk_push_tail(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, &node);
            note_peak_rw(chan);
            if (node.has_deadline) {
                chan_note_deadline_locked(chan, node.deadline_ns);
            }
            for (;;) {
                if (node.done) {
                    st_mutex_unlock(&chan->mu);
                    return 1;
                }
                if (node.closed_wake) {
                    st_mutex_unlock(&chan->mu);
                    return -1;
                }
                if (node.timed_out) {
                    st_mutex_unlock(&chan->mu);
                    return -2;
                }
                if (chan->len > 0 || (chan->cap == 0 && (chan->blk_send_head || chan->sw_len > 0))) {
                    blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, &node);
                    st_mutex_unlock(&chan->mu);
                    goto recv_retry;
                }
                if (chan->closed) {
                    blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, &node);
                    st_mutex_unlock(&chan->mu);
                    return -1;
                }
                if (fib->frame->cancelled) {
                    blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, &node);
                    st_mutex_unlock(&chan->mu);
                    return -3;
                }
                if (node.has_deadline && slime_monotonic_now_ns() >= node.deadline_ns) {
                    blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, &node);
                    st_mutex_unlock(&chan->mu);
                    return -2;
                }
                st_mutex_unlock(&chan->mu);
                fib->internal_wait = node.has_deadline ? NULL : "Chan.recv_wait";
                st_fiber_yield(fib);
                fib->internal_wait = NULL;
                st_mutex_lock(&chan->mu);
            }
        }
#endif
        blk_push_tail(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, &node);
        note_peak_rw(chan);
        chan->os_waiters++;
        int result = 0;
        for (;;) {
            if (node.done) {
                result = 1;
                break;
            }
            if (node.closed_wake || chan->closed) {
                blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, &node);
                result = -1;
                break;
            }
            if (node.timed_out) {
                result = -2;
                break;
            }
            if (chan->sw_len > 0) {
                blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, &node);
                result = 0;
                break;
            }
            if (!node.has_deadline) {
                st_cond_wait(&chan->wait_cv, &chan->mu);
                continue;
            }
            now = slime_monotonic_now_ns();
            if (now >= deadline_ns) {
                blk_unlink(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count, &node);
                result = -2;
                break;
            }
            st_cond_wait_ns(&chan->wait_cv, &chan->mu, deadline_ns - now);
        }
        chan->os_waiters--;
        st_mutex_unlock(&chan->mu);
        if (result != 0) {
            return result;
        }
    }
}

int slime_chan_send_wait_blocking(
    slime_chan_t *chan,
    const void *item,
    uint64_t deadline_ns,
    void *out_rejected) {
    if (!chan || !item) {
        return -1;
    }
#if ST_HAS_FIBERS
    st_fiber_t *fib = st_get_cur_fiber();
#endif
    for (;;) {
        slime_task_id_t wake_recv = 0;
        SLIME_REC_TLS_FLUSH();
        st_mutex_lock(&chan->mu);
#if ST_HAS_FIBERS
        if (fib && fib->frame->cancelled) {
            st_mutex_unlock(&chan->mu);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return -3;
        }
#endif
        if (chan->closed) {
            chan->rejected_closed_total++;
            st_mutex_unlock(&chan->mu);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return -1;
        }
        if (chan->blk_recv_head && (chan->cap == 0 || chan->len == 0)) {
            st_wakes_t skipped_wakes = {0};
            st_blk_node_t *br = blk_pop_live_recv_locked(chan, &skipped_wakes);
            if (br) {
                memcpy(br->dst, item, chan->elem_size);
                br->done = true;
                wake_recv = br->tid;
                chan->sent_total++;
                chan->recv_total++;
                if (wake_recv == 0) {
                    chan_notify_locked(chan);
                }
                st_mutex_unlock(&chan->mu);
                publish_wakes(&skipped_wakes, chan->pool);
                if (wake_recv != 0) {
                    wake_task(chan->pool, wake_recv);
                }
                return 1;
            }
            if (skipped_wakes.first) {
                st_mutex_unlock(&chan->mu);
                publish_wakes(&skipped_wakes, chan->pool);
                continue;
            }
        }
        if (chan->cap > 0 && chan->len < chan->cap) {
            size_t tail = (chan->head + chan->len) % chan->cap;
            memcpy(chan->buf + tail * chan->elem_size, item, chan->elem_size);
            chan->len++;
            note_peak_len(chan);
            chan->seq++;
            chan->sent_total++;
            chan_notify_locked(chan);
            chan_signal_wake_locked(chan);
            st_mutex_lock(&chan->pool->mu);
            wake_recv = pop_live_recv_waiter_locked(chan);
            st_mutex_unlock(&chan->pool->mu);
            st_mutex_unlock(&chan->mu);
            if (wake_recv != 0) {
                wake_task(chan->pool, wake_recv);
            }
            return 1;
        }
        if (chan->cap == 0 && chan->rw_len > 0) {
            st_mutex_unlock(&chan->mu);
            int rc = slime_chan_try_send_owned(chan, item, out_rejected);
            if (rc != 0) {
                return rc;
            }
            continue;
        }
        uint64_t now = slime_monotonic_now_ns();
        if (now >= deadline_ns) {
            st_mutex_unlock(&chan->mu);
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return -2;
        }
        st_blk_node_t node;
        memset(&node, 0, sizeof(node));
        node.src = item;
        node.deadline_ns = deadline_ns;
        node.has_deadline = (deadline_ns != UINT64_MAX);
#if ST_HAS_FIBERS
        if (fib) {
            node.tid = fib->tid;
            blk_push_tail(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count, &node);
            note_peak_sw(chan);
            if (node.has_deadline) {
                chan_note_deadline_locked(chan, node.deadline_ns);
            }
            if (chan->cap == 0) {
                chan_signal_wake_locked(chan);
            }
            for (;;) {
                if (node.done) {
                    st_mutex_unlock(&chan->mu);
                    return 1;
                }
                int fail_rc = 0;
                if (node.closed_wake) {
                    fail_rc = -1;
                } else if (node.timed_out) {
                    fail_rc = -2;
                } else if (node.cancelled_wake) {
                    fail_rc = -3;
                } else if (fib->frame->cancelled) {
                    blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count, &node);
                    fail_rc = -3;
                } else if (chan->closed) {
                    blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count, &node);
                    fail_rc = -1;
                } else if (node.has_deadline && slime_monotonic_now_ns() >= node.deadline_ns) {
                    blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count, &node);
                    fail_rc = -2;
                }
                if (fail_rc != 0) {
                    st_mutex_unlock(&chan->mu);
                    if (out_rejected) {
                        memcpy(out_rejected, item, chan->elem_size);
                    }
                    return fail_rc;
                }
                st_mutex_unlock(&chan->mu);
                fib->internal_wait = node.has_deadline ? NULL : "Chan.send_wait";
                st_fiber_yield(fib);
                fib->internal_wait = NULL;
                st_mutex_lock(&chan->mu);
            }
        }
#endif
        blk_push_tail(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count, &node);
        note_peak_sw(chan);
        if (chan->cap == 0) {
            chan_signal_wake_locked(chan);
        }
        chan->os_waiters++;
        int result = 0;
        for (;;) {
            if (node.done) {
                result = 1;
                break;
            }
            if (node.closed_wake || chan->closed) {
                blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count, &node);
                result = -1;
                break;
            }
            if (node.timed_out) {
                result = -2;
                break;
            }
            if (chan->rw_len > 0) {
                blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count, &node);
                result = 0;
                break;
            }
            if (!node.has_deadline) {
                st_cond_wait(&chan->wait_cv, &chan->mu);
                continue;
            }
            now = slime_monotonic_now_ns();
            if (now >= deadline_ns) {
                blk_unlink(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count, &node);
                result = -2;
                break;
            }
            st_cond_wait_ns(&chan->wait_cv, &chan->mu, deadline_ns - now);
        }
        chan->os_waiters--;
        st_mutex_unlock(&chan->mu);
        if (result < 0) {
            if (out_rejected) {
                memcpy(out_rejected, item, chan->elem_size);
            }
            return result;
        }
        if (result == 1) {
            return 1;
        }
    }
}

size_t slime_chan_waiter_count(slime_chan_t *chan) {
    if (!chan) {
        return 0;
    }
    st_mutex_lock(&chan->mu);
    size_t n = chan->sw_len + chan->rw_len + chan->sr_len + chan->blk_send_len + chan->blk_recv_len;
    st_mutex_unlock(&chan->mu);
    return n;
}

void slime_chan_close(slime_chan_t *chan, slime_task_id_t by_task) {
    if (!chan) {
        return;
    }
    slime_task_pool_t *pool = chan->pool;
    st_wakes_t wakes = {0};
    st_mutex_lock(&chan->mu);
    if (chan->closed) {
        st_mutex_unlock(&chan->mu);
        return;
    }
    chan->closed = true;
    chan_notify_locked(chan);
    chan_signal_wake_locked(chan);
    uint64_t seq = ++chan->seq;
    st_mutex_lock(&pool->mu);
    for (uint32_t idx = chan->sw_head; idx != UINT32_MAX; idx = chan->send_waiters[idx].next) {
        st_chan_sender_t *sender = &chan->send_waiters[idx];
        record_send_res_locked(chan, sender->task_id, -1, sender->item);
        finish_poll_wait_locked(chan, sender->task_id, &wakes);
    }
    for (uint32_t idx = chan->rw_head; idx != UINT32_MAX; idx = chan->recv_waiters[idx].next) {
        free(chan->recv_waiters[idx].handoff);
        chan->recv_waiters[idx].handoff = NULL;
        finish_poll_wait_locked(chan, chan->recv_waiters[idx].task_id, &wakes);
    }
    while (chan->blk_send_head) {
        st_blk_node_t *bs = blk_pop_head(&chan->blk_send_head, &chan->blk_send_tail, &chan->blk_send_len, &chan->blk_timed_count);
        bs->closed_wake = true;
        stage_wake_locked(&wakes, pool, bs->tid);
    }
    while (chan->blk_recv_head) {
        st_blk_node_t *br = blk_pop_head(&chan->blk_recv_head, &chan->blk_recv_tail, &chan->blk_recv_len, &chan->blk_timed_count);
        br->closed_wake = true;
        stage_wake_locked(&wakes, pool, br->tid);
    }
    st_mutex_unlock(&pool->mu);
    free(chan->send_waiters);
    chan->send_waiters = NULL;
    chan->sw_cap = chan->sw_used = chan->sw_len = 0;
    chan->sw_head = chan->sw_tail = chan->sw_free = UINT32_MAX;
    st_id_map_free(&chan->sw_map);
    free(chan->sw_heap);
    chan->sw_heap = NULL;
    chan->sw_heap_len = chan->sw_heap_cap = 0;
    free(chan->recv_waiters);
    chan->recv_waiters = NULL;
    chan->rw_cap = chan->rw_used = chan->rw_len = 0;
    chan->rw_head = chan->rw_tail = chan->rw_free = UINT32_MAX;
    st_id_map_free(&chan->rw_map);
    free(chan->rw_heap);
    chan->rw_heap = NULL;
    chan->rw_heap_len = chan->rw_heap_cap = 0;
    chan_set_earliest_locked(chan, UINT64_MAX);
    st_mutex_unlock(&chan->mu);

    slime_runtime_event_t ev;
    ev.kind = SLIME_EV_CHAN_CLOSE;
    ev.task_id = by_task;
    ev.sync_id = chan->id;
    ev.resource_slot = 0;
    ev.seq = seq;
    ev.label = chan->label;
    emit_event(pool, ev);
    publish_wakes(&wakes, pool);
}

#ifdef _WIN32
static void st_wake_wsa_startup(void) {
    static volatile LONG state = 0;
    if (InterlockedCompareExchange(&state, 1, 0) == 0) {
        WSADATA data;
        (void)WSAStartup(MAKEWORD(2, 2), &data);
        InterlockedExchange(&state, 2);
    } else {
        while (InterlockedCompareExchange(&state, 2, 2) != 2) Sleep(0);
    }
}
static void wake_drain_fd(int rfd, bool is_eventfd) {
    (void)is_eventfd;
    uint8_t buf[64];
    for (;;) {
        int n = recvfrom((SOCKET)(intptr_t)rfd, (char *)buf, (int)sizeof(buf), 0, NULL, NULL);
        if (n > 0) continue;
        if (n < 0 && WSAGetLastError() == WSAEINTR) continue;
        break;
    }
}
#else
static void wake_drain_fd(int rfd, bool is_eventfd) {
    if (is_eventfd) {
        uint64_t val = 0;
        ssize_t n;
        do {
            n = read(rfd, &val, sizeof(val));
        } while (n < 0 && errno == EINTR);
        (void)n;
        return;
    }
    uint8_t buf[64];
    for (;;) {
        ssize_t n = read(rfd, buf, sizeof(buf));
        if (n > 0) continue;
        if (n < 0 && errno == EINTR) continue;
        break;
    }
}
#endif

int slime_chan_wake_fd(slime_chan_t *chan) {
    if (!chan) return -1;
    st_mutex_lock(&chan->mu);
    if (chan->wake_read_fd < 0) {
#ifdef _WIN32
        st_wake_wsa_startup();
        SOCKET rd = socket(AF_INET, SOCK_DGRAM, 0);
        SOCKET wr = INVALID_SOCKET;
        if (rd != INVALID_SOCKET) {
            struct sockaddr_in addr;
            memset(&addr, 0, sizeof(addr));
            addr.sin_family = AF_INET;
            addr.sin_addr.s_addr = htonl(0x7f000001u);
            addr.sin_port = 0;
            if (bind(rd, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
                int alen = (int)sizeof(addr);
                if (getsockname(rd, (struct sockaddr *)&addr, &alen) == 0) {
                    wr = socket(AF_INET, SOCK_DGRAM, 0);
                    if (wr != INVALID_SOCKET) {
                        if (connect(wr, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
                            u_long one = 1;
                            (void)ioctlsocket(rd, FIONBIO, &one);
                            (void)ioctlsocket(wr, FIONBIO, &one);
                            chan->wake_read_fd = (int)(intptr_t)rd;
                            chan->wake_write_fd = (int)(intptr_t)wr;
                            rd = INVALID_SOCKET;
                            wr = INVALID_SOCKET;
                        } else {
                            closesocket(wr);
                            wr = INVALID_SOCKET;
                        }
                    }
                }
            }
            if (rd != INVALID_SOCKET) closesocket(rd);
            if (wr != INVALID_SOCKET) closesocket(wr);
        }
#else
        if (chan->wake_read_fd < 0) {
#if defined(__linux__)
            int efd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
            if (efd >= 0) {
                chan->wake_read_fd = efd;
                chan->wake_write_fd = efd;
            }
#else
            int fds[2] = { -1, -1 };
            if (pipe(fds) == 0) {
                int ok = 1;
                for (int i = 0; i < 2; i++) {
                    int fl = fcntl(fds[i], F_GETFL, 0);
                    int fdfl = fcntl(fds[i], F_GETFD, 0);
                    if (fl < 0 || fcntl(fds[i], F_SETFL, fl | O_NONBLOCK) < 0 ||
                        fdfl < 0 || fcntl(fds[i], F_SETFD, fdfl | FD_CLOEXEC) < 0) {
                        ok = 0;
                    }
                }
                if (ok) {
                    chan->wake_read_fd = fds[0];
                    chan->wake_write_fd = fds[1];
                } else {
                    close(fds[0]);
                    close(fds[1]);
                }
            }
#endif
        }
#endif
    }
    int rfd = chan->wake_read_fd;
    st_mutex_unlock(&chan->mu);
    return rfd;
}

void slime_chan_wake_arm(slime_chan_t *chan) {
    if (!chan) return;
    st_mutex_lock(&chan->mu);
    if (chan->wake_read_fd >= 0) {
        /* A new observer must not drain a notification still owed to a
         * parked peer. Holding mu makes this check atomic with send/close. */
        bool pending = chan->len || chan->closed ||
                       (!chan->cap && (chan->blk_send_head || chan->sw_len));
        if (chan->wake_signaled && (!chan->wake_waiters || !pending)) {
            wake_drain_fd(chan->wake_read_fd, chan->wake_read_fd == chan->wake_write_fd);
            chan->wake_signaled = false;
        }
        chan->wake_waiters++;
    }
    st_mutex_unlock(&chan->mu);
}

void slime_chan_wake_disarm(slime_chan_t *chan) {
    if (!chan) return;
    st_mutex_lock(&chan->mu);
    if (chan->wake_waiters) chan->wake_waiters--;
    st_mutex_unlock(&chan->mu);
}
