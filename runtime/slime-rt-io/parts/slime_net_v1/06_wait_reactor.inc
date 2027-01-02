
static void net_wait_release(slime_net_v1_t *net, int chan_active, const slime_wait_chan_t *chan,
    net_slot_t **held, net_slot_t **stack_held, size_t held_n, net_slot_t *lslot) {
    if (chan_active) chan->wake_disarm(chan->chan);
    for (size_t i = 0; i < held_n; i++) slot_release(net, held[i], 0);
    if (held != stack_held) free(held);
    slot_release(net, lslot, 1);
}
static void reactor_note_tag(slime_net_v1_t *net, uint64_t tag, uint64_t wait_gen, uint64_t seen_gen,
    int *sig_fired, int *chan_fired, int *listen_fired, uint64_t *out_ready_indices, size_t ready_cap, size_t *ready_n) {
    if (tag == SLIME_NET_TAG_SIGWAKE) *sig_fired = 1;
    else if (tag == SLIME_NET_TAG_CHAN) *chan_fired = 1;
    else if (tag == SLIME_NET_TAG_LISTENER) *listen_fired = 1;
    else if (tag >= SLIME_NET_TAG_STREAM_BASE) {
        uint64_t idx = tag - SLIME_NET_TAG_STREAM_BASE;
        if (idx >= net->reactor_slot_cap) return;
        if (net->slot_wait_gen[idx] != wait_gen) reactor_drop_stream(net, idx);
        else if (net->slot_seen_gen[idx] != seen_gen) {
            net->slot_seen_gen[idx] = seen_gen;
            if (out_ready_indices && *ready_n < ready_cap) out_ready_indices[(*ready_n)++] = (uint64_t)net->slot_to_vec[idx];
        }
    }
}
slime_io_err_t slime_net_v1_wait(
    slime_net_v1_t *net,
    uint64_t listener,
    const uint64_t *conns,
    size_t conn_count,
    const slime_wait_chan_t *chan,
    uint64_t deadline_ns,
    uint32_t *out_kind,
    uint64_t *out_stream,
    uint64_t *out_ready_indices,
    size_t ready_cap,
    size_t *out_ready_count,
    void *out_msg) {
    if (!net || !out_kind || (conn_count > 0 && !conns)) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    if (out_ready_count) *out_ready_count = 0;
    if (out_stream) *out_stream = 0;
    *out_kind = SLIME_WAIT_TIME_UP;

    int lfd = -1;
    net_slot_t *lslot = NULL;
    if (listener != 0 && (net->max_conns == 0u || atomic_load_explicit(&net->live_streams, memory_order_relaxed) < net->max_conns)) {
        lslot = slot_acquire(&net->listeners, net->chunk_base_size, listener, &lfd, NULL);
        if (!lslot) return SLIME_IO_ERR_STALE_HANDLE;
    }

    int chan_wfd = -1;
    int chan_active = 0;
    if (chan && chan->chan && chan->try_recv && chan->wake_fd && chan->wake_arm && chan->wake_disarm) {
        chan_wfd = chan->wake_fd(chan->chan);
        if (chan_wfd >= 0) {
            chan_active = 1;
            int crc = chan_recheck(chan, &chan_active, out_msg);
            if (crc == 1) {
                chan->wake_disarm(chan->chan);
                slot_release(net, lslot, 1);
                *out_kind = SLIME_WAIT_MESSAGE;
                return SLIME_IO_OK;
            }
            /* Closed channels stay inactive: keep waiting on sockets/listener. */
        }
    }

    net_slot_t *stack_held[64];
    net_slot_t **held = (conn_count <= 64u) ? stack_held : (net_slot_t **)calloc(conn_count, sizeof(*held));
    if (!held) {
        if (chan_active) chan->wake_disarm(chan->chan);
        slot_release(net, lslot, 1);
        return SLIME_IO_ERR_OTHER;
    }
    size_t held_n = 0;
    for (size_t i = 0; i < conn_count; i++) {
        int sfd = -1;
        net_slot_t *hs = slot_acquire(&net->streams, net->chunk_base_size, conns[i], &sfd, NULL);
        if (hs) held[held_n++] = hs;
    }
    if (!lslot && !chan_active && conn_count > 0 && held_n == 0) {
        if (held != stack_held) free(held);
        *out_kind = SLIME_WAIT_TIME_UP;
        return SLIME_IO_OK;
    }

#if defined(SLIME_NET_KQUEUE) || defined(SLIME_NET_EPOLL)
    /* Only one thread may drive the persistent reactor at a time; concurrent
     * waiters fall through to the stateless poll(2) path below without touching
     * shared reactor_*, slot_*, cur_*, wait_prio, or s/l->watched_* fields. */
    if (atomic_exchange_explicit(&net->reactor_busy, 1u, memory_order_acq_rel) == 0u) {
    slime_io_err_t reactor_err = SLIME_IO_OK;
    int rfd = -1;
    pthread_mutex_lock(&net->mu);
    pthread_mutex_lock(&net->reactor_mu);
    if (ensure_reactor_locked(net) != 0) {
        reactor_err = SLIME_IO_ERR_IO;
    } else if (lslot && (!lslot->used || lslot->exhausted || lslot->gen != slime_handle_gen(listener))) {
        reactor_err = SLIME_IO_ERR_STALE_HANDLE;
    } else {
        rfd = net->reactor_fd;
        int want_chan_fd = chan_active ? chan_wfd : -1;
        const void *want_chan_ptr = chan_active ? chan->chan : NULL;
        if (net->reactor_chan_fd != want_chan_fd || net->reactor_chan_ptr != want_chan_ptr) {
            if (net->reactor_chan_fd >= 0 && net->reactor_chan_fd != want_chan_fd) {
                reactor_detach_fd_locked(net, net->reactor_chan_fd, SLIME_EV_READ);
            }
            if (want_chan_fd >= 0) {
                reactor_watch_fd_locked(net, want_chan_fd, 0, SLIME_EV_READ, SLIME_NET_TAG_CHAN);
            }
            net->reactor_chan_fd = want_chan_fd;
            net->reactor_chan_ptr = want_chan_ptr;
        }
        uint64_t want_listener = lslot ? listener : 0;
        if (net->reactor_listener_handle != want_listener) {
            reactor_detach_fd_locked(net, net->reactor_listener_fd, SLIME_EV_READ);
            if (lslot) reactor_watch_fd_locked(net, lfd, 0, SLIME_EV_READ, SLIME_NET_TAG_LISTENER);
            net->reactor_listener_handle = want_listener;
            net->reactor_listener_fd = lfd;
        }
        int want_sig_fd = atomic_load_explicit(&g_signal_wake_fd, memory_order_acquire);
#if defined(_WIN32)
        want_sig_fd = -1;
#endif
        if (net->reactor_sig_fd != want_sig_fd) {
            if (net->reactor_sig_fd >= 0) {
                reactor_detach_fd_locked(net, net->reactor_sig_fd, SLIME_EV_READ);
            }
            if (want_sig_fd >= 0) {
                reactor_watch_fd_locked(net, want_sig_fd, 0, SLIME_EV_READ, SLIME_NET_TAG_SIGWAKE);
            }
            net->reactor_sig_fd = want_sig_fd;
        }
        size_t cur_stream_cap = atomic_load_explicit(&net->streams.cap, memory_order_acquire);
        if (cur_stream_cap > net->reactor_slot_cap
            && ensure_reactor_slot_arrays_locked(net, cur_stream_cap) != 0) {
            reactor_err = SLIME_IO_ERR_IO;
        }
    }
    if (reactor_err != SLIME_IO_OK) {
        pthread_mutex_unlock(&net->reactor_mu);
        pthread_mutex_unlock(&net->mu);
        net_wait_release(net, chan_active, chan, held, stack_held, held_n, lslot);
        atomic_store_explicit(&net->reactor_busy, 0u, memory_order_release);
        return reactor_err;
    }
    uint64_t wait_gen = ++net->cur_wait_gen;
    if (wait_gen == 0) {
        memset(net->slot_wait_gen, 0, net->reactor_slot_cap * sizeof(uint64_t));
        wait_gen = ++net->cur_wait_gen;
    }
    pthread_mutex_unlock(&net->reactor_mu);

    /* A stream slot's lifetime (used/fd/gen/watched) is stable while net->mu
     * is held; close/accept/connect all serialize on it. Stable idle streams
     * take only this one lock, no allocation, and no per-stream mutex. */
    for (size_t i = 0; i < conn_count; i++) {
        uint64_t h = conns[i];
        if (!slime_handle_valid(h)) continue;
        uint32_t slot = slime_handle_slot(h);
        uint32_t idx = slot - 1u;
        if ((size_t)idx >= net->reactor_slot_cap) continue;
        net_slot_t *s = slot_table_at(&net->streams, net->chunk_base_size, (size_t)idx);
        if (!s) continue;
        if (s->used && !s->exhausted && s->gen == slime_handle_gen(h) && s->fd >= 0) {
            uint8_t want = SLIME_EV_READ
                | (atomic_load_explicit(&s->want_write, memory_order_relaxed) ? SLIME_EV_WRITE : 0);
            int fd = s->fd;
            if (s->watched_fd != fd || s->watched_events != want) {
                uint8_t prev = (s->watched_fd == fd) ? s->watched_events : 0;
                pthread_mutex_lock(&net->reactor_mu);
                reactor_watch_fd_locked(net, fd, prev, want, SLIME_NET_TAG_STREAM_BASE + (uint64_t)idx);
                pthread_mutex_unlock(&net->reactor_mu);
                s->watched_fd = fd;
                s->watched_events = want;
            }
            net->slot_to_vec[idx] = (uint32_t)i;
            net->slot_wait_gen[idx] = wait_gen;
        }
    }
    pthread_mutex_unlock(&net->mu);

    slime_io_err_t rc = SLIME_IO_OK;
    for (;;) {
        int timeout_ms = -1;
        uint64_t rem_ns = 0;
        if (deadline_ns == 0) {
            timeout_ms = 0;
        } else if (deadline_ns != UINT64_MAX) {
            uint64_t now = net_now_ns();
            if (now >= deadline_ns) {
                *out_kind = SLIME_WAIT_TIME_UP;
                break;
            }
            rem_ns = deadline_ns - now;
            uint64_t ms = (rem_ns + 999999ULL) / 1000000ULL;
            timeout_ms = (ms > (uint64_t)INT_MAX) ? INT_MAX : (int)ms;
        }

        int hooked = 0;
        int fast_n = 0;
#if defined(SLIME_NET_KQUEUE)
        struct kevent evs[128];
        struct timespec ts_zero = { 0, 0 };
        if (deadline_ns != 0) fast_n = kevent(rfd, NULL, 0, evs, 128, &ts_zero);
#else
        struct epoll_event evs[128];
        if (deadline_ns != 0) fast_n = epoll_wait(rfd, evs, 128, 0);
#endif
        if (deadline_ns != 0 && fast_n == 0) {
            net_waiter_t waiter;
            int any_closing = 0;
            pthread_mutex_lock(&net->mu);
            if (lslot && atomic_load_explicit(&lslot->closing, memory_order_relaxed)) any_closing = 1;
            for (size_t i = 0; !any_closing && i < held_n; i++) {
                if (atomic_load_explicit(&held[i]->closing, memory_order_relaxed)) any_closing = 1;
            }
            if (!any_closing) net_waiter_add_locked(net, &waiter);
            pthread_mutex_unlock(&net->mu);
            if (any_closing) {
                if (lslot && atomic_load_explicit(&lslot->closing, memory_order_acquire)) rc = SLIME_IO_ERR_CLOSED;
                else *out_kind = SLIME_WAIT_TIME_UP;
                break;
            }
            short hrev = 0;
            int hrc = wait_fd_closing(rfd, POLLIN, deadline_ns, &hrev, &waiter.closed);
            pthread_mutex_lock(&net->mu);
            net_waiter_remove_locked(net, &waiter);
            int own_closing = 0;
            if (hrc == -3) {
                if (lslot && atomic_load_explicit(&lslot->closing, memory_order_acquire)) own_closing = 1;
                for (size_t i = 0; !own_closing && i < held_n; i++) {
                    if (atomic_load_explicit(&held[i]->closing, memory_order_acquire)) own_closing = 1;
                }
            }
            pthread_mutex_unlock(&net->mu);
            if (hrc == 0) {
                hooked = 1;
            } else if (hrc == -2) {
                *out_kind = SLIME_WAIT_TIME_UP;
                break;
            } else if (hrc == -3) {
                if (!own_closing) continue;
                if (lslot && atomic_load_explicit(&lslot->closing, memory_order_acquire)) rc = SLIME_IO_ERR_CLOSED;
                else *out_kind = SLIME_WAIT_TIME_UP;
                break;
            } else if (hrc < 0) {
                rc = SLIME_IO_ERR_IO;
                break;
            }
        }

        int chan_fired = 0;
        int listen_fired = 0;
        int sig_fired = 0;
        size_t ready_n = 0;
        uint64_t seen_gen = ++net->cur_seen_gen;
        if (seen_gen == 0) {
            memset(net->slot_seen_gen, 0, net->reactor_slot_cap * sizeof(uint64_t));
            seen_gen = ++net->cur_seen_gen;
        }

#if defined(SLIME_NET_KQUEUE)
        struct timespec ts = { 0, 0 };
        const struct timespec *tsp = NULL;
        if (deadline_ns == 0 || hooked) {
            tsp = &ts;
        } else if (deadline_ns != UINT64_MAX) {
            ts.tv_sec = (time_t)(rem_ns / 1000000000ULL);
            ts.tv_nsec = (long)(rem_ns % 1000000000ULL);
            tsp = &ts;
        }
        int n = fast_n > 0 ? fast_n : kevent(rfd, NULL, 0, evs, 128, tsp);
        if (n < 0) {
            if (errno == EINTR) {
                slime_net_signal_wake_fn sw = atomic_load_explicit(&g_signal_wake_hook, memory_order_acquire);
                if (sw && sw()) { *out_kind = SLIME_WAIT_TIME_UP; break; }
                continue;
            }
            rc = map_net_errno(errno);
            break;
        }
        for (int i = 0; i < n; i++)
            reactor_note_tag(net, (uint64_t)(uintptr_t)evs[i].udata, wait_gen, seen_gen, &sig_fired, &chan_fired, &listen_fired, out_ready_indices, ready_cap, &ready_n);
#else
        int wait_ms = hooked ? 0 : timeout_ms;
        int n = fast_n > 0 ? fast_n : epoll_wait(rfd, evs, 128, wait_ms);
        if (n < 0) {
            if (errno == EINTR) {
                slime_net_signal_wake_fn sw = atomic_load_explicit(&g_signal_wake_hook, memory_order_acquire);
                if (sw && sw()) { *out_kind = SLIME_WAIT_TIME_UP; break; }
                continue;
            }
            rc = map_net_errno(errno);
            break;
        }
        for (int i = 0; i < n; i++)
            reactor_note_tag(net, evs[i].data.u64, wait_gen, seen_gen, &sig_fired, &chan_fired, &listen_fired, out_ready_indices, ready_cap, &ready_n);
#endif
        (void)timeout_ms;
        if (n == 0) {
            if (hooked) continue;
            *out_kind = SLIME_WAIT_TIME_UP;
            break;
        }
        if (sig_fired) {
            drain_sig_wake_fd(atomic_load_explicit(&g_signal_wake_fd, memory_order_acquire));
            *out_kind = SLIME_WAIT_TIME_UP;
            break;
        }

        /* Rotate tie-break order across Message, Ready, and Visitor to prevent starvation. */
        uint8_t start_p = net->wait_prio;
        net->wait_prio = (uint8_t)((start_p + 1u) % 3u);
        int decided = 0;
        for (uint8_t step = 0; step < 3u && !decided; step++) {
            uint8_t p = (uint8_t)((start_p + step) % 3u);
            if (p == 0u && chan_fired && chan_active) {
                int crc = chan->try_recv(chan->chan, out_msg);
                if (crc == 1) {
                    *out_kind = SLIME_WAIT_MESSAGE;
                    decided = 1;
                } else if (crc == -1) {
                    chan->wake_disarm(chan->chan);
                    chan_active = 0;
                    reactor_disable_chan(net);
                } else {
                    /* Stale wake or another consumer won: re-arm before retrying. */
                    chan->wake_disarm(chan->chan);
                    crc = chan_recheck(chan, &chan_active, out_msg);
                    if (crc == 1) {
                        *out_kind = SLIME_WAIT_MESSAGE;
                        decided = 1;
                    } else if (crc == -1) {
                        reactor_disable_chan(net);
                    }
                }
            } else if (p == 1u && ready_n > 0) {
                *out_kind = SLIME_WAIT_READY;
                if (out_ready_count) *out_ready_count = ready_n;
                decided = 1;
            } else if (p == 2u && listen_fired && out_stream) {
                slime_sockaddr_t peer;
                memset(&peer, 0, sizeof(peer));
                slime_io_err_t arc = slime_net_v1_tcp_accept(net, listener, 0, out_stream, &peer);
                if (arc == SLIME_IO_OK) {
                    *out_kind = SLIME_WAIT_VISITOR;
                    decided = 1;
                } else if (arc != SLIME_IO_ERR_WOULD_BLOCK) {
                    rc = arc;
                    decided = 1;
                }
            }
        }
        if (decided) break;
    }
    net_wait_release(net, chan_active, chan, held, stack_held, held_n, lslot);
    atomic_store_explicit(&net->reactor_busy, 0u, memory_order_release);
    return rc;
    }
#endif
    /* Portable poll(2) fallback (also used when another thread owns the shared reactor). */
    int sig_wfd = atomic_load_explicit(&g_signal_wake_fd, memory_order_acquire);
#if defined(_WIN32)
    sig_wfd = -1;
#endif
    size_t extra = (lfd >= 0 ? 1u : 0u) + (chan_active ? 1u : 0u) + (sig_wfd >= 0 ? 1u : 0u);
    size_t total = extra + conn_count;
    struct pollfd stack_pfds[64];
    uint64_t stack_tags[64];
    int stack_fds[64];
    short stack_events[64];
    short stack_revents[64];
    struct pollfd *pfds = (total <= 64u) ? stack_pfds : (struct pollfd *)malloc(total * sizeof(*pfds));
    uint64_t *tags = (total <= 64u) ? stack_tags : (uint64_t *)malloc(total * sizeof(*tags));
    int *map_fds = (total <= 64u) ? stack_fds : (int *)malloc(total * sizeof(*map_fds));
    short *map_events = (total <= 64u) ? stack_events : (short *)malloc(total * sizeof(*map_events));
    short *map_revents = (total <= 64u) ? stack_revents : (short *)malloc(total * sizeof(*map_revents));
    if (!pfds || !tags || !map_fds || !map_events || !map_revents) {
        if (pfds != stack_pfds) free(pfds);
        if (tags != stack_tags) free(tags);
        if (map_fds != stack_fds) free(map_fds);
        if (map_events != stack_events) free(map_events);
        if (map_revents != stack_revents) free(map_revents);
        net_wait_release(net, chan_active, chan, held, stack_held, held_n, lslot);
        return SLIME_IO_ERR_OTHER;
    }
    slime_io_err_t rc = SLIME_IO_OK;
    for (;;) {
        size_t m = 0;
        if (chan_active) {
            pfds[m].fd = chan_wfd; pfds[m].events = POLLIN; pfds[m].revents = 0;
            map_fds[m] = chan_wfd; map_events[m] = POLLIN;
            tags[m++] = SLIME_NET_TAG_CHAN;
        }
        if (sig_wfd >= 0) {
            pfds[m].fd = sig_wfd; pfds[m].events = POLLIN; pfds[m].revents = 0;
            map_fds[m] = sig_wfd; map_events[m] = POLLIN;
            tags[m++] = SLIME_NET_TAG_SIGWAKE;
        }
        if (lfd >= 0) {
            pfds[m].fd = lfd; pfds[m].events = POLLIN; pfds[m].revents = 0;
            map_fds[m] = lfd; map_events[m] = POLLIN;
            tags[m++] = SLIME_NET_TAG_LISTENER;
        }
        for (size_t i = 0; i < conn_count; i++) {
            uint64_t h = conns[i];
            if (!slime_handle_valid(h)) continue;
            uint32_t slot = slime_handle_slot(h);
            net_slot_t *s = slot_table_at(&net->streams, net->chunk_base_size, (size_t)(slot - 1u));
            if (!s) continue;
            pthread_mutex_lock(&s->mu);
            if (s->used && !s->exhausted && s->gen == slime_handle_gen(h) && s->fd >= 0) {
                pfds[m].fd = s->fd;
                pfds[m].events = (short)(POLLIN | (atomic_load_explicit(&s->want_write, memory_order_relaxed) ? POLLOUT : 0));
                pfds[m].revents = 0;
                map_fds[m] = s->fd;
                map_events[m] = pfds[m].events;
                tags[m++] = SLIME_NET_TAG_STREAM_BASE + i;
            }
            pthread_mutex_unlock(&s->mu);
        }
        int timeout_ms = -1;
        if (deadline_ns == 0) {
            timeout_ms = 0;
        } else if (deadline_ns != UINT64_MAX) {
            uint64_t now = net_now_ns();
            if (now >= deadline_ns) { *out_kind = SLIME_WAIT_TIME_UP; break; }
            uint64_t ms = (deadline_ns - now + 999999ULL) / 1000000ULL;
            timeout_ms = (ms > (uint64_t)INT_MAX) ? INT_MAX : (int)ms;
        }
        int hooked = 0;
        if (deadline_ns != 0) {
            slime_net_wait_many_closing_fn mchook = atomic_load_explicit(&g_wait_many_closing_hook, memory_order_acquire);
            slime_net_wait_many_fn hook = atomic_load_explicit(&g_wait_many_hook, memory_order_acquire);
            if (mchook || hook) {
                net_waiter_t waiter;
                int any_closing = 0;
                pthread_mutex_lock(&net->mu);
                if (lslot && atomic_load_explicit(&lslot->closing, memory_order_relaxed)) any_closing = 1;
                for (size_t i = 0; !any_closing && i < held_n; i++) {
                    if (atomic_load_explicit(&held[i]->closing, memory_order_relaxed)) any_closing = 1;
                }
                if (!any_closing) net_waiter_add_locked(net, &waiter);
                pthread_mutex_unlock(&net->mu);
                if (any_closing) {
                    if (lslot && atomic_load_explicit(&lslot->closing, memory_order_acquire)) rc = SLIME_IO_ERR_CLOSED;
                    else *out_kind = SLIME_WAIT_TIME_UP;
                    break;
                }
                int hrc = mchook
                    ? mchook(map_fds, map_events, map_revents, m, deadline_ns, (const void *)&waiter.closed)
                    : hook(map_fds, map_events, map_revents, m, deadline_ns);
                pthread_mutex_lock(&net->mu);
                net_waiter_remove_locked(net, &waiter);
                int own_closing = 0;
                if (hrc == -3) {
                    if (lslot && atomic_load_explicit(&lslot->closing, memory_order_acquire)) own_closing = 1;
                    for (size_t i = 0; !own_closing && i < held_n; i++) {
                        if (atomic_load_explicit(&held[i]->closing, memory_order_acquire)) own_closing = 1;
                    }
                }
                pthread_mutex_unlock(&net->mu);
                if (hrc == 0) {
                    hooked = 1;
                    size_t any = 0;
                    for (size_t i = 0; i < m; i++) {
                        pfds[i].revents = map_revents[i];
                        if (map_revents[i] != 0) any++;
                    }
                    if (any == 0) continue;
                } else if (hrc == -2) {
                    *out_kind = SLIME_WAIT_TIME_UP;
                    break;
                } else if (hrc == -3) {
                    if (!own_closing) continue;
                    if (lslot && atomic_load_explicit(&lslot->closing, memory_order_acquire)) rc = SLIME_IO_ERR_CLOSED;
                    else *out_kind = SLIME_WAIT_TIME_UP;
                    break;
                } else if (hrc < 0) {
                    rc = SLIME_IO_ERR_IO;
                    break;
                }
            }
        }
        if (!hooked) {
            int pr = poll(pfds, (nfds_t)m, timeout_ms);
            if (pr < 0) {
                if (errno == EINTR) {
                    slime_net_signal_wake_fn sw = atomic_load_explicit(&g_signal_wake_hook, memory_order_acquire);
                    if (sw && sw()) { *out_kind = SLIME_WAIT_TIME_UP; break; }
                    continue;
                }
                rc = map_net_errno(errno);
                break;
            }
            if (pr == 0) { *out_kind = SLIME_WAIT_TIME_UP; break; }
        }
        size_t ready_n = 0;
        int decided = 0;
        for (size_t i = 0; i < m; i++) {
            if (pfds[i].revents == 0) continue;
            if (tags[i] == SLIME_NET_TAG_CHAN && chan_active) {
                int crc = chan->try_recv(chan->chan, out_msg);
                if (crc == 1) { *out_kind = SLIME_WAIT_MESSAGE; decided = 1; break; }
                if (crc == -1) {
                    chan->wake_disarm(chan->chan);
                    chan_active = 0;
                } else {
                    chan->wake_disarm(chan->chan);
                    crc = chan_recheck(chan, &chan_active, out_msg);
                    if (crc == 1) { *out_kind = SLIME_WAIT_MESSAGE; decided = 1; break; }
                }
            } else if (tags[i] == SLIME_NET_TAG_SIGWAKE) {
                drain_sig_wake_fd(sig_wfd);
                *out_kind = SLIME_WAIT_TIME_UP;
                decided = 1;
                break;
            } else if (tags[i] == SLIME_NET_TAG_LISTENER && out_stream) {
                slime_sockaddr_t peer;
                memset(&peer, 0, sizeof(peer));
                slime_io_err_t arc = slime_net_v1_tcp_accept(net, listener, 0, out_stream, &peer);
                if (arc == SLIME_IO_OK) { *out_kind = SLIME_WAIT_VISITOR; decided = 1; break; }
                if (arc != SLIME_IO_ERR_WOULD_BLOCK) { rc = arc; decided = 1; break; }
            } else if (tags[i] >= SLIME_NET_TAG_STREAM_BASE) {
                if (out_ready_indices && ready_n < ready_cap) {
                    out_ready_indices[ready_n++] = tags[i] - SLIME_NET_TAG_STREAM_BASE;
                }
            }
        }
        if (decided) break;
        if (ready_n > 0) {
            *out_kind = SLIME_WAIT_READY;
            if (out_ready_count) *out_ready_count = ready_n;
            break;
        }
    }
    if (pfds != stack_pfds) free(pfds);
    if (tags != stack_tags) free(tags);
    if (map_fds != stack_fds) free(map_fds);
    if (map_events != stack_events) free(map_events);
    if (map_revents != stack_revents) free(map_revents);
    net_wait_release(net, chan_active, chan, held, stack_held, held_n, lslot);
    return rc;
}

slime_io_err_t slime_net_v1_wait_probe(
    slime_net_v1_t *net, uint64_t listener, const uint64_t *conns, size_t conn_count,
    uint32_t *out_kind, uint64_t *out_stream, uint64_t *out_ready_indices, size_t ready_cap,
    size_t *out_ready_count, int *out_fds, short *out_events, size_t fds_cap,
    size_t *out_fd_count, int *out_ready_flag) {
    if (!net || !out_kind || !out_ready_flag || (conn_count > 0 && !conns)) return SLIME_IO_ERR_INVALID_INPUT;
    *out_ready_flag = 0; *out_kind = SLIME_WAIT_TIME_UP;
    if (out_ready_count) *out_ready_count = 0;
    if (out_fd_count) *out_fd_count = 0;
    if (out_stream) *out_stream = 0;
    int lfd = -1; net_slot_t *lslot = NULL;
    if (listener && (net->max_conns == 0u || atomic_load_explicit(&net->live_streams, memory_order_relaxed) < net->max_conns)) {
        lslot = slot_acquire(&net->listeners, net->chunk_base_size, listener, &lfd, NULL);
        if (!lslot) return SLIME_IO_ERR_STALE_HANDLE;
        if (atomic_load_explicit(&lslot->closing, memory_order_acquire)) { slot_release(net, lslot, 1); return SLIME_IO_ERR_CLOSED; }
        if (out_stream) {
            slime_sockaddr_t peer = {0};
            slime_io_err_t arc = slime_net_v1_tcp_accept(net, listener, 0, out_stream, &peer);
            if (arc == SLIME_IO_OK) { slot_release(net, lslot, 1); *out_kind = SLIME_WAIT_VISITOR; *out_ready_flag = 1; return SLIME_IO_OK; }
            if (arc != SLIME_IO_ERR_WOULD_BLOCK) { slot_release(net, lslot, 1); return arc; }
        }
    }
    size_t k = 0;
    if (lslot && out_fds && out_events && k < fds_cap) { out_fds[k] = lfd; out_events[k] = POLLIN; k++; }
    if (conn_count > 0) {
        struct pollfd spfds[64]; uint64_t stags[64]; net_slot_t *sheld[64];
        struct pollfd *pfds = conn_count <= 64u ? spfds : (struct pollfd *)malloc(conn_count * sizeof(*pfds));
        uint64_t *tags = conn_count <= 64u ? stags : (uint64_t *)malloc(conn_count * sizeof(*tags));
        net_slot_t **held = conn_count <= 64u ? sheld : (net_slot_t **)malloc(conn_count * sizeof(*held));
        if (!pfds || !tags || !held) {
            if (pfds != spfds) free(pfds); if (tags != stags) free(tags); if (held != sheld) free(held);
            slot_release(net, lslot, 1); return SLIME_IO_ERR_OTHER;
        }
        size_t hn = 0;
        for (size_t i = 0; i < conn_count; i++) {
            int sfd = -1; net_slot_t *hs = slot_acquire(&net->streams, net->chunk_base_size, conns[i], &sfd, NULL);
            if (!hs) continue;
            short ev = (short)(POLLIN | (atomic_load_explicit(&hs->want_write, memory_order_relaxed) ? POLLOUT : 0));
            if (atomic_load_explicit(&hs->closing, memory_order_acquire)) { slot_release(net, hs, 0); continue; }
            held[hn] = hs; tags[hn] = (uint64_t)i;
            pfds[hn].fd = sfd; pfds[hn].events = ev; pfds[hn].revents = 0; hn++;
        }
        size_t rn = 0;
        if (hn > 0 && poll(pfds, (nfds_t)hn, 0) > 0) {
            for (size_t i = 0; i < hn; i++) if (pfds[i].revents && out_ready_indices && rn < ready_cap) out_ready_indices[rn++] = tags[i];
        }
        if (rn > 0) {
            *out_kind = SLIME_WAIT_READY; *out_ready_flag = 1;
            if (out_ready_count) *out_ready_count = rn;
        } else if (out_fds && out_events) {
            for (size_t i = 0; i < hn && k < fds_cap; i++) { out_fds[k] = pfds[i].fd; out_events[k] = pfds[i].events; k++; }
        }
        for (size_t i = 0; i < hn; i++) slot_release(net, held[i], 0);
        if (pfds != spfds) free(pfds); if (tags != stags) free(tags); if (held != sheld) free(held);
    }
    if (out_fd_count) *out_fd_count = k;
    slot_release(net, lslot, 1);
    return SLIME_IO_OK;
}
