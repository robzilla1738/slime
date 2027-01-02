//! Selective native LLVM IR emission for v0.0.7 capability calls
//! (`Clock`, `Fs`, `Net`, `Db`, `Process`, `Console`, `Http`, `Ws`, `Tls`).
//!
//! Emits declarations ONLY for `@slime_cap_*` runtime symbols actually referenced by
//! `Statement::CapabilityCall` in `Target::Native` modules (`0 B` for pure/Wasm programs).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use slime_mir::{Module, Statement};

use crate::emit::Target;

/// Returns the native C ABI symbol name for a supported `(cap, method)` call.
pub(crate) fn native_cap_symbol(cap: &str, method: &str) -> Option<&'static str> {
    Some(match (cap, method) {
        ("Clock", "now_ns") => "slime_cap_clock_now_ns",
        ("Clock", "unix_ms") => "slime_cap_clock_unix_ms",
        ("Clock", "delta_secs") => "slime_cap_clock_delta_secs",
        ("Clock", "sleep_until_ns") => "slime_cap_clock_sleep_until_ns",
        ("Clock", "poll_ready_timers") => "slime_cap_clock_poll_ready_timers",
        ("Clock", "deadline_after_ns") => "slime_cap_clock_deadline_after_ns",
        ("Clock", "is_expired") => "slime_cap_clock_is_expired",

        ("Fs", "open") => "slime_cap_fs_open",
        ("Fs", "file_read") => "slime_cap_fs_file_read",
        ("Fs", "file_write") => "slime_cap_fs_file_write",
        ("Fs", "file_sync") => "slime_cap_fs_file_sync",
        ("Fs", "file_close") => "slime_cap_fs_file_close",
        ("Fs", "stat") => "slime_cap_fs_stat",
        ("Fs", "rename") => "slime_cap_fs_rename",
        ("Fs", "sync_dir") => "slime_cap_fs_sync_dir",
        ("Fs", "remove") => "slime_cap_fs_remove",
        ("Fs", "mkdir_all" | "mkdir_p") => "slime_cap_fs_mkdir_all",
        ("Fs", "read_bytes") => "slime_cap_fs_read_bytes",
        ("Fs", "write_atomic") => "slime_cap_fs_write_atomic",
        ("Fs", "exists") => "slime_cap_fs_exists",
        ("Fs", "read_dir") => "slime_cap_fs_read_dir",

        ("Net", "tcp_listen") => "slime_cap_net_tcp_listen",
        ("Net", "tcp_listen_addr") => "slime_cap_net_tcp_listen_addr",
        ("Net", "tcp_connect") => "slime_cap_net_tcp_connect",
        ("Net", "tcp_connect_host") => "slime_cap_net_tcp_connect_host",
        ("Net", "h3_listen") => "slime_cap_net_h3_listen",
        ("Net", "h3_address") => "slime_cap_net_h3_address",
        ("Net", "h3_accept") => "slime_cap_net_h3_accept",
        ("Net", "h3_connect") => "slime_cap_net_h3_connect",
        ("Net", "h3_open") => "slime_cap_net_h3_open",
        ("Net", "h3_open_deadline") => "slime_cap_net_h3_open_deadline",
        ("Net", "h3_receive") => "slime_cap_net_h3_receive",
        ("Net", "h3_receive_deadline") => "slime_cap_net_h3_receive_deadline",
        ("Net", "h3_respond") => "slime_cap_net_h3_respond",
        ("Net", "h3_response") => "slime_cap_net_h3_response",
        ("Net", "h3_head") => "slime_cap_net_h3_head",
        ("Net", "h3_read") => "slime_cap_net_h3_read",
        ("Net", "h3_trailers") => "slime_cap_net_h3_trailers",
        ("Net", "h3_write") => "slime_cap_net_h3_write",
        ("Net", "h3_finish") => "slime_cap_net_h3_finish",
        ("Net", "h3_close") => "slime_cap_net_h3_close",
        ("Net", "tcp_connect_host_phased") => "slime_cap_net_tcp_connect_host_phased",
        ("Net", "resolve_host") => "slime_cap_net_resolve_host",
        ("Net", "tcplistener_local_addr") => "slime_cap_net_tcplistener_local_addr",
        ("Net", "tcpstream_peer_addr") => "slime_cap_net_tcpstream_peer_addr",
        ("Net", "tcplistener_accept") => "slime_cap_net_tcplistener_accept",
        ("Net", "tcplistener_close") => "slime_cap_net_tcplistener_close",
        ("Net", "tcpstream_read") => "slime_cap_net_tcpstream_read",
        ("Net", "tcpstream_write") => "slime_cap_net_tcpstream_write",
        ("Net", "tcpstream_poll_ready") => "slime_cap_net_tcpstream_poll_ready",
        ("Net", "tcpstream_shutdown_write") => "slime_cap_net_tcpstream_shutdown_write",
        ("Net", "tcpstream_close") => "slime_cap_net_tcpstream_close",

        ("Db", "open") => "slime_cap_db_open",
        ("Db", "canon_json") => "slime_cap_db_canon_json",
        ("Db", "dbconn_prepare") => "slime_cap_db_dbconn_prepare",
        ("Db", "dbconn_begin_tx") => "slime_cap_db_dbconn_begin_tx",
        ("Db", "dbconn_set_busy_deadline") => "slime_cap_db_dbconn_set_busy_deadline",
        ("Db", "dbconn_schema_version") => "slime_cap_db_dbconn_schema_version",
        ("Db", "dbconn_last_error_detail") => "slime_cap_db_dbconn_last_error_detail",
        ("Db", "dbconn_close") => "slime_cap_db_dbconn_close",
        ("Db", "dbstmt_bind_i64") => "slime_cap_db_dbstmt_bind_i64",
        ("Db", "dbstmt_bind_f64") => "slime_cap_db_dbstmt_bind_f64",
        ("Db", "dbstmt_bind_text") => "slime_cap_db_dbstmt_bind_text",
        ("Db", "dbstmt_bind_blob") => "slime_cap_db_dbstmt_bind_blob",
        ("Db", "dbstmt_bind_null") => "slime_cap_db_dbstmt_bind_null",
        ("Db", "dbstmt_query") => "slime_cap_db_dbstmt_query",
        ("Db", "dbstmt_exec") => "slime_cap_db_dbstmt_exec",
        ("Db", "dbstmt_finalize") => "slime_cap_db_dbstmt_finalize",
        ("Db", "dbtx_commit") => "slime_cap_db_dbtx_commit",
        ("Db", "dbtx_rollback") => "slime_cap_db_dbtx_rollback",
        ("Db", "dbrows_col_count") => "slime_cap_db_dbrows_col_count",
        ("Db", "dbrows_row_count") => "slime_cap_db_dbrows_row_count",
        ("Db", "dbrows_col_name") => "slime_cap_db_dbrows_col_name_ptr",
        ("Db", "dbrows_cell_type") => "slime_cap_db_dbrows_cell_type",
        ("Db", "dbrows_cell_i64") => "slime_cap_db_dbrows_cell_i64",
        ("Db", "dbrows_cell_f64") => "slime_cap_db_dbrows_cell_f64",
        ("Db", "dbrows_cell_bytes") => "slime_cap_db_dbrows_cell_bytes_ptr",
        ("Db", "dbrows_free") => "slime_cap_db_dbrows_free",

        ("Stdio", "read_bytes") => "slime_cap_process_read_bytes",
        ("Stdio", "write_bytes") => "slime_cap_process_write_bytes",
        ("Stdio", "flush") => "slime_cap_process_flush",
        ("Process", "arg_count") => "slime_cap_process_arg_count",
        ("Process", "arg") => "slime_cap_process_arg",
        ("Process", "env") => "slime_cap_process_env",
        ("Process", "current_dir") => "slime_cap_process_current_dir",
        ("Process", "install_shutdown_signals") => "slime_cap_process_install_shutdown_signals",
        ("Process", "install_signals") => "slime_cap_process_install_signals",
        ("Process", "shutdown_requested") => "slime_cap_process_shutdown_requested",
        ("Process", "poll_signal") => "slime_cap_process_poll_signal",
        ("Process", "wait_signal") => "slime_cap_process_wait_signal",
        ("Process", "signal_count") => "slime_cap_process_signal_count",
        ("Process", "shutdown_count") => "slime_cap_process_shutdown_count",
        ("Process", "shutdown_escalated") => "slime_cap_process_shutdown_escalated",
        ("Process", "shutdown_reason") => "slime_cap_process_shutdown_reason",
        ("Process", "shutdown_phase") => "slime_cap_process_shutdown_phase",
        ("Process", "set_shutdown_phase") => "slime_cap_process_set_shutdown_phase",
        ("Process", "mark_stopped") => "slime_cap_process_mark_stopped",
        ("Process", "child_scope_open") => "slime_cap_process_child_scope_open",
        ("Process", "child_spawn") => "slime_cap_process_child_spawn",
        ("Process", "child_wait") => "slime_cap_process_child_wait",
        ("Process", "child_kill") => "slime_cap_process_child_kill",
        ("Process", "child_scope_close") => "slime_cap_process_child_scope_close",
        ("Process", "child_run_piped") => "slime_cap_process_child_run_piped",
        ("Process", "child_pipe_exit_code") => "slime_cap_process_child_pipe_exit_code",
        ("Process", "child_pipe_stdout") => "slime_cap_process_child_pipe_stdout",
        ("Process", "child_pipe_stderr") => "slime_cap_process_child_pipe_stderr",
        ("Process", "child_pipe_free") => "slime_cap_process_child_pipe_free",
        ("Process", "stdin_readline") => "slime_cap_process_stdin_readline",
        ("Process", "exit") => "slime_cap_process_exit",

        ("Http", "parse_request") => "slime_cap_http_parse_request",
        ("Http", "parse_response") => "slime_cap_http_parse_response",
        ("Http", "parse_response_eof") => "slime_cap_http_parse_response_eof",
        ("Http", "httpreq_status") => "slime_cap_http_httpreq_status",
        ("Http", "encode_response") => "slime_cap_http_encode_response",
        ("Http", "httpreq_method") => "slime_cap_http_httpreq_method",
        ("Http", "httpreq_path") => "slime_cap_http_httpreq_path",
        ("Http", "httpreq_header") => "slime_cap_http_httpreq_header",
        ("Http", "httpreq_body") => "slime_cap_http_httpreq_body",
        ("Http", "httpreq_content_length") => "slime_cap_http_httpreq_content_length",
        ("Http", "httpreq_keep_alive") => "slime_cap_http_httpreq_keep_alive",
        ("Http", "httpreq_chunked") => "slime_cap_http_httpreq_chunked",
        ("Http", "httpreq_consumed") => "slime_cap_http_httpreq_consumed",
        ("Http", "httpreq_body_offset") => "slime_cap_http_httpreq_body_offset",
        ("Http", "httpreq_free") => "slime_cap_http_httpreq_free",

        ("Ws", "accept_key") => "slime_cap_ws_accept_key",
        ("Ws", "server_upgrade") => "slime_cap_ws_server_upgrade",
        ("Ws", "verify_client_upgrade") => "slime_cap_ws_verify_client_upgrade",
        ("Ws", "encode_frame") => "slime_cap_ws_encode_frame",
        ("Ws", "decode_frame") => "slime_cap_ws_decode_frame",
        ("Ws", "session_open") => "slime_cap_ws_session_open",
        ("Ws", "wssession_close_frame") => "slime_cap_ws_wssession_close_frame",
        ("Ws", "wssession_close") => "slime_cap_ws_wssession_close",
        ("Ws", "wsframe_fin") => "slime_cap_ws_wsframe_fin",
        ("Ws", "wsframe_opcode") => "slime_cap_ws_wsframe_opcode",
        ("Ws", "wsframe_close_code") => "slime_cap_ws_wsframe_close_code",
        ("Ws", "wsframe_consumed") => "slime_cap_ws_wsframe_consumed",
        ("Ws", "wsframe_payload") => "slime_cap_ws_wsframe_payload",
        ("Ws", "wsframe_free") => "slime_cap_ws_wsframe_free",

        ("Tls", "server_ctx") => "slime_cap_tls_server_ctx",
        ("Tls", "client_ctx") => "slime_cap_tls_client_ctx",
        ("Tls", "tlsserverctx_rotate") => "slime_cap_tls_tlsserverctx_rotate",
        ("Tls", "tlsserverctx_epoch") => "slime_cap_tls_tlsserverctx_epoch",
        ("Tls", "tlsserverctx_accept") => "slime_cap_tls_tlsserverctx_accept",
        ("Tls", "tlsserverctx_free") => "slime_cap_tls_tlsserverctx_free",
        ("Tls", "tlsclientctx_connect") => "slime_cap_tls_tlsclientctx_connect",
        ("Tls", "tlsclientctx_free") => "slime_cap_tls_tlsclientctx_free",
        ("Tls", "tlsstream_read") => "slime_cap_tls_tlsstream_read",
        ("Tls", "tlsstream_write") => "slime_cap_tls_tlsstream_write",
        ("Tls", "tlsstream_set_timeout") => "slime_cap_tls_tlsstream_set_timeout",
        ("Tls", "tlsstream_poll_ready") => "slime_cap_tls_tlsstream_poll_ready",
        ("Tls", "tlsstream_shutdown") => "slime_cap_tls_tlsstream_shutdown",
        ("Tls", "tlsstream_version") => "slime_cap_tls_tlsstream_version",
        ("Tls", "tlsstream_alpn") => "slime_cap_tls_tlsstream_alpn",
        ("Tls", "tlsstream_close") => "slime_cap_tls_tlsstream_close",

        ("Desktop", "open") => "slime_cap_desktop_open",
        ("Desktop", "desktopwindow_close") => "slime_cap_desktop_close",
        ("Desktop", "desktopwindow_next_event") => "slime_cap_desktop_next_event",
        ("Desktop", "desktopwindow_event_u32") => "slime_cap_desktop_event_u32",
        ("Desktop", "desktopwindow_event_f32") => "slime_cap_desktop_event_f32",
        ("Desktop", "desktopwindow_event_text") => "slime_cap_desktop_event_text",
        ("Desktop", "desktopwindow_get_size") => "slime_cap_desktop_get_size",
        ("Desktop", "desktopwindow_begin_frame") => "slime_cap_desktop_begin_frame",
        ("Desktop", "desktopwindow_end_frame") => "slime_cap_desktop_end_frame",
        ("Desktop", "desktopwindow_clipboard_get") => "slime_cap_desktop_clipboard_get",
        ("Desktop", "desktopwindow_clipboard_set") => "slime_cap_desktop_clipboard_set",
        ("Desktop", "desktopwindow_open_file_dialog") => "slime_cap_desktop_open_file_dialog",
        ("Desktop", "desktopwindow_save_file_dialog") => "slime_cap_desktop_save_file_dialog",
        ("Desktop", "pickedfile_read") => "slime_cap_desktop_file_read",
        ("Desktop", "pickedfile_display_name") => "slime_cap_desktop_file_display_name",
        ("Desktop", "pickedfile_write") => "slime_cap_desktop_file_write",
        ("Desktop", "pickedfile_close") => "slime_cap_desktop_file_close",
        ("Desktop", "desktopwindow_clear_color") => "slime_cap_desktop_clear",
        ("Desktop", "desktopwindow_fill_rect") => "slime_cap_desktop_fill_rect",
        ("Desktop", "desktopwindow_stroke_rect") => "slime_cap_desktop_stroke_rect",
        ("Desktop", "desktopwindow_draw_line") => "slime_cap_desktop_draw_line",
        ("Desktop", "desktopwindow_fill_circle") => "slime_cap_desktop_fill_circle",
        ("Desktop", "desktopwindow_push_clip") => "slime_cap_desktop_push_clip",
        ("Desktop", "desktopwindow_pop_clip") => "slime_cap_desktop_pop_clip",
        ("Desktop", "desktopwindow_draw_text") => "slime_cap_desktop_draw_text",
        ("Desktop", "desktopwindow_text_width") => "slime_cap_desktop_text_width",
        ("Desktop", "desktopwindow_text_input_start") => "slime_cap_desktop_text_input_start",
        ("Desktop", "desktopwindow_text_input_stop") => "slime_cap_desktop_text_input_stop",
        ("Desktop", "desktopwindow_a11y_begin") => "slime_cap_desktop_a11y_begin",
        ("Desktop", "desktopwindow_a11y_push") => "slime_cap_desktop_a11y_push",
        ("Desktop", "desktopwindow_a11y_commit") => "slime_cap_desktop_a11y_commit",
        ("Desktop", "desktopwindow_menu_begin") => "slime_cap_desktop_menu_begin",
        ("Desktop", "desktopwindow_menu_push") => "slime_cap_desktop_menu_push",
        ("Desktop", "desktopwindow_menu_commit") => "slime_cap_desktop_menu_commit",
        _ => return None,
    })
}

/// Emits `declare` lines only for `@slime_cap_*` symbols referenced by `m` on `Target::Native`.
pub(crate) fn emit_declarations(out: &mut String, m: &Module, target: Target, fault_inject: bool) {
    if target != Target::Native {
        return;
    }
    let mut syms = BTreeSet::new();
    for f in &m.functions {
        for b in &f.blocks {
            for s in &b.stmts {
                if let Statement::CapabilityCall { cap, method, .. } = s {
                    if fault_inject && cap == "Db" && method == "barrier" {
                        syms.insert("slime_cap_db_barrier");
                        continue;
                    }
                    if let Some(sym) = native_cap_symbol(cap, method) {
                        syms.insert(sym);
                        if matches!(h3_signature(sym), Some((_, H3Output::Bytes))) {
                            syms.insert("slime_cap_net_h3_free");
                        }
                        match sym {
                            "slime_cap_fs_read_bytes" => {
                                syms.insert("slime_cap_fs_free_buf");
                            }
                            "slime_cap_fs_read_dir" => {
                                syms.insert("slime_cap_fs_free_names");
                                syms.insert("strlen");
                            }
                            "slime_cap_db_canon_json" => {
                                syms.insert("slime_cap_db_free_buf");
                            }
                            "slime_cap_process_read_bytes"
                            | "slime_cap_process_stdin_readline"
                            | "slime_cap_process_current_dir"
                            | "slime_cap_process_child_pipe_stdout"
                            | "slime_cap_process_child_pipe_stderr" => {
                                syms.insert("slime_cap_process_free_buf");
                            }
                            "slime_cap_http_encode_response" => {
                                syms.insert("slime_cap_http_free_buf");
                            }
                            "slime_cap_ws_accept_key"
                            | "slime_cap_ws_server_upgrade"
                            | "slime_cap_ws_encode_frame"
                            | "slime_cap_ws_wssession_close_frame" => {
                                syms.insert("slime_cap_ws_free_buf");
                            }
                            "slime_cap_desktop_event_text"
                            | "slime_cap_desktop_clipboard_get"
                            | "slime_cap_desktop_file_display_name"
                            | "slime_cap_desktop_file_read" => {
                                syms.insert("slime_cap_desktop_free_buf");
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    if syms.is_empty() {
        return;
    }
    for sym in syms {
        if let Some((args, result)) = h3_signature(sym) {
            let mut fields = args.iter().map(H3Arg::llvm).collect::<Vec<_>>();
            match result {
                H3Output::Unit => {}
                H3Output::Handle => fields.push("ptr"),
                H3Output::Bytes => fields.push("ptr, ptr"),
            }
            let _ = writeln!(out, "declare i32 @{sym}({}) nounwind", fields.join(", "));
            continue;
        }
        let sig = match sym {
            "slime_cap_net_h3_free" => format!("declare void @{sym}(ptr) nounwind"),
            "slime_cap_clock_now_ns" | "slime_cap_clock_unix_ms" | "slime_cap_clock_poll_ready_timers" => {
                "declare i64 @".to_owned() + sym + "() nounwind"
            }
            "slime_cap_clock_delta_secs" => format!("declare float @{sym}() nounwind"),
            "slime_cap_clock_sleep_until_ns" | "slime_cap_clock_deadline_after_ns" => {
                format!("declare i64 @{sym}(i64) nounwind")
            }
            "slime_cap_clock_is_expired" => format!("declare i8 @{sym}(i64) nounwind"),

            "slime_cap_fs_open" => format!("declare i32 @{sym}(ptr, i64, i32, ptr) nounwind"),
            "slime_cap_fs_file_read" | "slime_cap_fs_file_write" => {
                format!("declare i32 @{sym}(i64, ptr, i64, ptr) nounwind")
            }
            "slime_cap_fs_file_sync" | "slime_cap_fs_file_close" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_fs_stat" | "slime_cap_fs_exists" => format!("declare i32 @{sym}(ptr, i64, ptr) nounwind"),
            "slime_cap_fs_rename" | "slime_cap_fs_write_atomic" => format!("declare i32 @{sym}(ptr, i64, ptr, i64) nounwind"),
            "slime_cap_fs_sync_dir" | "slime_cap_fs_remove" | "slime_cap_fs_mkdir_all" => {
                format!("declare i32 @{sym}(ptr, i64) nounwind")
            }
            "slime_cap_fs_free_buf" => format!("declare void @{sym}(ptr) nounwind"),
            "slime_cap_fs_read_dir" | "slime_cap_fs_read_bytes" => format!("declare i32 @{sym}(ptr, i64, ptr, ptr) nounwind"),
            "slime_cap_fs_free_names" => format!("declare void @{sym}(ptr, i64) nounwind"),
            "strlen" => "declare i64 @strlen(ptr) nounwind".to_owned(),

            "slime_cap_net_tcp_listen" => format!("declare i32 @{sym}(i32, i32, ptr) nounwind"),
            "slime_cap_net_tcp_listen_addr" => format!("declare i32 @{sym}(ptr, i64, ptr) nounwind"),
            "slime_cap_net_tcp_connect" => format!("declare i32 @{sym}(i32, i32, i64, ptr) nounwind"),
            "slime_cap_net_tcp_connect_host" => format!("declare i32 @{sym}(ptr, i64, i32, i64, ptr) nounwind"),
            "slime_cap_net_tcp_connect_host_phased" => format!("declare i32 @{sym}(ptr, i64, i32, i64, i64, ptr) nounwind"),
            "slime_cap_net_tcplistener_local_addr" | "slime_cap_net_tcpstream_peer_addr" => format!("declare i32 @{sym}(i64, ptr) nounwind"),
            "slime_cap_net_resolve_host" => format!("declare i32 @{sym}(ptr, i64, ptr) nounwind"),
            "slime_cap_net_tcplistener_accept" => format!("declare i32 @{sym}(i64, i64, ptr, ptr) nounwind"),
            "slime_cap_net_tcplistener_close" | "slime_cap_net_tcpstream_shutdown_write" | "slime_cap_net_tcpstream_close" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_net_tcpstream_read" | "slime_cap_net_tcpstream_write" => {
                format!("declare i32 @{sym}(i64, ptr, i64, i64, ptr) nounwind")
            }
            "slime_cap_net_tcpstream_poll_ready" => format!("declare i32 @{sym}(i64, i32, i64, ptr) nounwind"),

            "slime_cap_db_open" => format!("declare i32 @{sym}(ptr, i64, i64, ptr) nounwind"),
            "slime_cap_db_dbconn_prepare" => format!("declare i32 @{sym}(i64, ptr, i64, ptr) nounwind"),
            "slime_cap_db_dbconn_begin_tx" => format!("declare i32 @{sym}(i64, i64, ptr) nounwind"),
            "slime_cap_db_dbconn_set_busy_deadline" => format!("declare i32 @{sym}(i64, i64) nounwind"),
            "slime_cap_db_dbconn_schema_version" => format!("declare i32 @{sym}(i64, ptr) nounwind"),
            "slime_cap_db_dbconn_close" | "slime_cap_db_dbstmt_finalize" | "slime_cap_db_dbtx_commit" | "slime_cap_db_dbtx_rollback" | "slime_cap_db_dbrows_free" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_db_dbstmt_bind_i64" => format!("declare i32 @{sym}(i64, i32, i64) nounwind"),
            "slime_cap_db_dbstmt_bind_f64" => format!("declare i32 @{sym}(i64, i32, double) nounwind"),
            "slime_cap_db_dbstmt_bind_text" | "slime_cap_db_dbstmt_bind_blob" => {
                format!("declare i32 @{sym}(i64, i32, ptr, i64) nounwind")
            }
            "slime_cap_db_dbstmt_bind_null" => format!("declare i32 @{sym}(i64, i32) nounwind"),
            "slime_cap_db_dbstmt_query" | "slime_cap_db_dbstmt_exec" => {
                format!("declare i32 @{sym}(i64, i64, ptr) nounwind")
            }
            "slime_cap_db_dbrows_col_count" | "slime_cap_db_dbrows_row_count" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_db_dbrows_col_name_ptr" => format!("declare i32 @{sym}(i64, i32, ptr, ptr) nounwind"),
            "slime_cap_db_dbrows_cell_type" | "slime_cap_db_dbrows_cell_i64" | "slime_cap_db_dbrows_cell_f64" => {
                format!("declare i32 @{sym}(i64, i32, i32, ptr) nounwind")
            }
            "slime_cap_db_dbrows_cell_bytes_ptr" => {
                format!("declare i32 @{sym}(i64, i32, i32, ptr, ptr) nounwind")
            }
            "slime_cap_db_canon_json" => format!("declare i32 @{sym}(ptr, i64, ptr, ptr) nounwind"),
            "slime_cap_db_barrier" => format!("declare i32 @{sym}(ptr, i64) nounwind"),
            "slime_cap_db_free_buf"
            | "slime_cap_process_free_buf"
            | "slime_cap_http_free_buf"
            | "slime_cap_ws_free_buf"
            | "slime_cap_desktop_free_buf" => {
                format!("declare void @{sym}(ptr) nounwind")
            }
            "slime_cap_db_dbconn_last_error_detail" => {
                format!("declare void @{sym}(i64, ptr, i64, ptr) nounwind")
            }

            "slime_cap_process_read_bytes" => format!("declare i32 @{sym}(i64, ptr, ptr) nounwind"),
            "slime_cap_process_write_bytes" => format!("declare i32 @{sym}(ptr, i64) nounwind"),
            "slime_cap_process_flush" => format!("declare i32 @{sym}() nounwind"),
            "slime_cap_process_arg_count" => format!("declare i32 @{sym}() nounwind"),
            "slime_cap_process_arg" => format!("declare i32 @{sym}(i32, ptr, ptr) nounwind"),
            "slime_cap_process_env" => format!("declare i32 @{sym}(ptr, i64, ptr, ptr) nounwind"),
            "slime_cap_process_install_shutdown_signals" => format!("declare void @{sym}() nounwind"),
            "slime_cap_process_install_signals" => format!("declare void @{sym}(i32) nounwind"),
            "slime_cap_process_shutdown_requested"
            | "slime_cap_process_shutdown_escalated" => format!("declare i8 @{sym}() nounwind"),
            "slime_cap_process_poll_signal"
            | "slime_cap_process_shutdown_count"
            | "slime_cap_process_shutdown_reason"
            | "slime_cap_process_shutdown_phase" => format!("declare i32 @{sym}() nounwind"),
            "slime_cap_process_wait_signal" => format!("declare i32 @{sym}(i64) nounwind"),
            "slime_cap_process_signal_count" => format!("declare i32 @{sym}(i32) nounwind"),
            "slime_cap_process_set_shutdown_phase" => format!("declare void @{sym}(i32) nounwind"),
            "slime_cap_process_mark_stopped" => {
                format!("declare void @{sym}(i32, i32, i8, i64, i64) nounwind")
            }
            "slime_cap_process_child_scope_open" => format!("declare i32 @{sym}(ptr) nounwind"),
            "slime_cap_process_child_spawn" => {
                format!("declare i32 @{sym}(i64, ptr, i64, ptr, i64, ptr) nounwind")
            }
            "slime_cap_process_child_wait" => {
                format!("declare i32 @{sym}(i64, i64, i64, ptr) nounwind")
            }
            "slime_cap_process_child_kill" => {
                format!("declare i32 @{sym}(i64, i64, i64) nounwind")
            }
            "slime_cap_process_child_scope_close" => {
                format!("declare i32 @{sym}(i64, i64) nounwind")
            }
            "slime_cap_process_child_run_piped" => {
                format!("declare i32 @{sym}(i64, ptr, i64, ptr, i64, ptr, i64, i64, i64, ptr) nounwind")
            }
            "slime_cap_process_child_pipe_exit_code" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_process_child_pipe_stdout"
            | "slime_cap_process_child_pipe_stderr" => {
                format!("declare void @{sym}(i64, ptr, ptr) nounwind")
            }
            "slime_cap_process_child_pipe_free" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_process_stdin_readline" | "slime_cap_process_current_dir" => {
                format!("declare i32 @{sym}(ptr, ptr) nounwind")
            }
            "slime_cap_process_exit" => format!("declare void @{sym}(i32) nounwind"),

            "slime_cap_http_parse_request"
            | "slime_cap_http_parse_response"
            | "slime_cap_http_parse_response_eof" => {
                format!("declare i32 @{sym}(ptr, i64, i32, i32, i32, ptr) nounwind")
            }
            "slime_cap_http_encode_response" => {
                format!("declare i32 @{sym}(i32, ptr, i64, ptr, i64, ptr, i64, ptr, i64, i8, ptr, ptr) nounwind")
            }
            "slime_cap_http_httpreq_method"
            | "slime_cap_http_httpreq_path"
            | "slime_cap_http_httpreq_body"
            | "slime_cap_ws_wsframe_payload"
            | "slime_cap_tls_tlsstream_alpn" => {
                format!("declare void @{sym}(i64, ptr, ptr) nounwind")
            }
            "slime_cap_http_httpreq_header" => {
                format!("declare i32 @{sym}(i64, ptr, i64, ptr, ptr) nounwind")
            }
            "slime_cap_http_httpreq_content_length"
            | "slime_cap_http_httpreq_consumed"
            | "slime_cap_http_httpreq_body_offset"
            | "slime_cap_ws_wsframe_consumed"
            | "slime_cap_tls_tlsserverctx_epoch" => format!("declare i64 @{sym}(i64) nounwind"),
            "slime_cap_http_httpreq_keep_alive"
            | "slime_cap_http_httpreq_chunked"
            | "slime_cap_ws_wsframe_fin" => format!("declare i8 @{sym}(i64) nounwind"),
            "slime_cap_http_httpreq_free"
            | "slime_cap_http_httpreq_status"
            | "slime_cap_ws_wssession_close"
            | "slime_cap_ws_wsframe_opcode"
            | "slime_cap_ws_wsframe_close_code"
            | "slime_cap_ws_wsframe_free"
            | "slime_cap_tls_tlsserverctx_free"
            | "slime_cap_tls_tlsclientctx_free"
            | "slime_cap_tls_tlsstream_shutdown"
            | "slime_cap_tls_tlsstream_version"
            | "slime_cap_tls_tlsstream_close" => format!("declare i32 @{sym}(i64) nounwind"),

            "slime_cap_ws_accept_key" => format!("declare i32 @{sym}(ptr, i64, ptr, ptr) nounwind"),
            "slime_cap_ws_server_upgrade" => {
                format!("declare i32 @{sym}(ptr, i64, i32, ptr, ptr) nounwind")
            }
            "slime_cap_ws_verify_client_upgrade" => {
                format!("declare i32 @{sym}(ptr, i64, ptr, i64, i32, ptr) nounwind")
            }
            "slime_cap_ws_encode_frame" => {
                format!("declare i32 @{sym}(i8, i32, ptr, i64, i8, i32, ptr, ptr) nounwind")
            }
            "slime_cap_ws_decode_frame" => {
                format!("declare i32 @{sym}(ptr, i64, i8, i32, ptr) nounwind")
            }
            "slime_cap_ws_session_open" => format!("declare i32 @{sym}(i32, i32, ptr) nounwind"),
            "slime_cap_ws_wssession_close_frame" => {
                format!("declare i32 @{sym}(i64, i32, ptr, ptr) nounwind")
            }

            "slime_cap_tls_server_ctx" => {
                format!("declare i32 @{sym}(ptr, i64, ptr, i64, i32, ptr, i64, ptr) nounwind")
            }
            "slime_cap_tls_client_ctx" => {
                format!("declare i32 @{sym}(ptr, i64, i8, i32, ptr, i64, ptr) nounwind")
            }
            "slime_cap_tls_tlsserverctx_rotate" => {
                format!("declare i32 @{sym}(i64, ptr, i64, ptr, i64) nounwind")
            }
            "slime_cap_tls_tlsserverctx_accept" => {
                format!("declare i32 @{sym}(i64, i64, i32, ptr) nounwind")
            }
            "slime_cap_tls_tlsclientctx_connect" => {
                format!("declare i32 @{sym}(i64, i64, ptr, i64, i32, ptr) nounwind")
            }
            "slime_cap_tls_tlsstream_read" | "slime_cap_tls_tlsstream_write" => {
                format!("declare i32 @{sym}(i64, ptr, i64, ptr) nounwind")
            }
            "slime_cap_tls_tlsstream_set_timeout" => {
                format!("declare i32 @{sym}(i64, i32, i32) nounwind")
            }
            "slime_cap_tls_tlsstream_poll_ready" => {
                format!("declare i32 @{sym}(i64, i32, i64, ptr) nounwind")
            }

            "slime_cap_desktop_open" => format!("declare i32 @{sym}(ptr, i64, i32, i32, ptr) nounwind"),
            "slime_cap_desktop_close"
            | "slime_cap_desktop_end_frame"
            | "slime_cap_desktop_file_close"
            | "slime_cap_desktop_pop_clip"
            | "slime_cap_desktop_text_input_stop"
            | "slime_cap_desktop_menu_commit" => format!("declare i32 @{sym}(i64) nounwind"),
            "slime_cap_desktop_next_event" => format!("declare i32 @{sym}(i64, i32, ptr) nounwind"),
            "slime_cap_desktop_event_u32" => format!("declare i32 @{sym}(i64, i32) nounwind"),
            "slime_cap_desktop_event_f32" => format!("declare float @{sym}(i64, i32) nounwind"),
            "slime_cap_desktop_event_text" | "slime_cap_desktop_clipboard_get" | "slime_cap_desktop_file_display_name" => {
                format!("declare i32 @{sym}(i64, ptr, ptr) nounwind")
            }
            "slime_cap_desktop_get_size" | "slime_cap_desktop_begin_frame" => {
                format!("declare i32 @{sym}(i64, ptr) nounwind")
            }
            "slime_cap_desktop_clipboard_set" => format!("declare i32 @{sym}(i64, ptr, i64) nounwind"),
            "slime_cap_desktop_open_file_dialog" | "slime_cap_desktop_save_file_dialog" => {
                format!("declare i32 @{sym}(i64, ptr, i64, ptr, i64, ptr) nounwind")
            }
            "slime_cap_desktop_file_read" => {
                format!("declare i32 @{sym}(i64, i64, i64, ptr, ptr) nounwind")
            }
            "slime_cap_desktop_file_write" => {
                format!("declare i32 @{sym}(i64, ptr, i64, ptr) nounwind")
            }
            "slime_cap_desktop_clear" => format!("declare i32 @{sym}(i64, i32) nounwind"),
            "slime_cap_desktop_fill_rect" => {
                format!("declare i32 @{sym}(i64, float, float, float, float, float, i32) nounwind")
            }
            "slime_cap_desktop_stroke_rect" => {
                format!("declare i32 @{sym}(i64, float, float, float, float, float, float, i32) nounwind")
            }
            "slime_cap_desktop_draw_line" => {
                format!("declare i32 @{sym}(i64, float, float, float, float, float, i32) nounwind")
            }
            "slime_cap_desktop_fill_circle" => {
                format!("declare i32 @{sym}(i64, float, float, float, i32) nounwind")
            }
            "slime_cap_desktop_push_clip" | "slime_cap_desktop_text_input_start" => {
                format!("declare i32 @{sym}(i64, float, float, float, float) nounwind")
            }
            "slime_cap_desktop_draw_text" => {
                format!("declare i32 @{sym}(i64, ptr, i64, float, float, float, i32, i32) nounwind")
            }
            "slime_cap_desktop_text_width" => {
                format!("declare float @{sym}(i64, ptr, i64, float, i32) nounwind")
            }
            "slime_cap_desktop_a11y_begin" | "slime_cap_desktop_menu_begin" => {
                format!("declare void @{sym}(i64) nounwind")
            }
            "slime_cap_desktop_a11y_push" => {
                format!("declare void @{sym}(i64, i64, i64, i32, i32, ptr, i64, ptr, i64, float, float, float, float, i32, i32) nounwind")
            }
            "slime_cap_desktop_a11y_commit" => format!("declare i32 @{sym}(i64, i64) nounwind"),
            "slime_cap_desktop_menu_push" => {
                format!("declare void @{sym}(i64, i64, i64, ptr, i64, ptr, i64, i32) nounwind")
            }
            _ => continue,
        };
        let _ = writeln!(out, "{sig}");
    }
    let _ = writeln!(out);
}

pub(super) enum H3Arg { Id, Status, Slice }
impl H3Arg {
    pub(super) fn llvm(&self) -> &'static str {
        match self { Self::Id => "i64", Self::Status => "i32", Self::Slice => "ptr, i64" }
    }
}

pub(super) enum H3Output { Unit, Handle, Bytes }

/// Keep LLVM declarations and the call-site argument expansion together.
pub(super) fn h3_signature(sym: &str) -> Option<(&'static [H3Arg], H3Output)> {
    use H3Arg::{Id, Slice, Status};
    use H3Output::{Bytes, Handle, Unit};
    Some(match sym.strip_prefix("slime_cap_net_h3_")? {
        "listen" => (&[Slice, Slice, Slice], Handle),
        "connect" => (&[Slice, Slice], Handle),
        "accept" | "receive" => (&[Id], Handle),
        "receive_deadline" => (&[Id, Id], Handle),
        "open" => (&[Id, Slice, Slice, Slice], Handle),
        "open_deadline" => (&[Id, Slice, Slice, Slice, Id], Handle),
        "address" | "head" | "read" | "trailers" => (&[Id], Bytes),
        "respond" => (&[Id, Status, Slice], Unit),
        "response" | "close" => (&[Id], Unit),
        "write" | "finish" => (&[Id, Slice], Unit),
        _ => return None,
    })
}
