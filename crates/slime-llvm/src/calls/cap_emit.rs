//! Selective native LLVM IR emission for v0.0.7 capability calls
//! (`Clock`, `Fs`, `Net`, `Db`, `Process`, `Console`, `Http`, `Ws`, `Tls`).
//!
//! Emits declarations ONLY for `@slime_cap_*` runtime symbols actually referenced by
//! `Statement::CapabilityCall` in `Target::Native` modules (`0 B` for pure/Wasm programs).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use slime_mir::{Module, Operand, Place, Statement, TrapCode, Type};

use crate::emit::{llvm_type, CodegenError, FnEmitter, Target};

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
        ("Net", "tcplistener_local_addr") => "slime_cap_net_tcplistener_local_addr",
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
        ("Process", "shutdown_requested") => "slime_cap_process_shutdown_requested",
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
                            | "slime_cap_process_current_dir" => {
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
        let sig = match sym {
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
            "slime_cap_net_tcplistener_local_addr" => format!("declare i32 @{sym}(i64, ptr) nounwind"),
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
            "slime_cap_process_shutdown_requested" => format!("declare i8 @{sym}() nounwind"),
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
            "slime_cap_desktop_event_text" | "slime_cap_desktop_clipboard_get" => {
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

impl<'a> FnEmitter<'a> {
    fn cap_slice_parts(&mut self, op: &Operand) -> Result<(String, String), CodegenError> {
        let (val, ty) = self.eval_operand(op)?;
        match ty {
            Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Slice { .. }) => {
                let loaded = self.next_tmp();
                let p = self.next_tmp();
                let l = self.next_tmp();
                let _ = writeln!(self.out, "  {loaded} = load %slime.Slice, ptr {val}");
                let _ = writeln!(self.out, "  {p} = extractvalue %slime.Slice {loaded}, 0");
                let _ = writeln!(self.out, "  {l} = extractvalue %slime.Slice {loaded}, 1");
                Ok((p, l))
            }
            Type::Slice { .. } => {
                let p = self.next_tmp();
                let l = self.next_tmp();
                let _ = writeln!(self.out, "  {p} = extractvalue %slime.Slice {val}, 0");
                let _ = writeln!(self.out, "  {l} = extractvalue %slime.Slice {val}, 1");
                Ok((p, l))
            }
            Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Table(_)) => {
                let p = self.next_tmp();
                let lp = self.next_tmp();
                let l32 = self.next_tmp();
                let l64 = self.next_tmp();
                let _ = writeln!(self.out, "  {p} = load ptr, ptr {val}");
                let _ = writeln!(self.out, "  {lp} = getelementptr %slime.Table, ptr {val}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {l32} = load i32, ptr {lp}");
                let _ = writeln!(self.out, "  {l64} = zext i32 {l32} to i64");
                Ok((p, l64))
            }
            Type::Table(_) => {
                let p = self.next_tmp();
                let l32 = self.next_tmp();
                let l64 = self.next_tmp();
                let _ = writeln!(self.out, "  {p} = extractvalue %slime.Table {val}, 0");
                let _ = writeln!(self.out, "  {l32} = extractvalue %slime.Table {val}, 1");
                let _ = writeln!(self.out, "  {l64} = zext i32 {l32} to i64");
                Ok((p, l64))
            }
            other => Err(CodegenError::new(format!(
                "expected slice or byte table operand for capability call, got {other:?}"
            ))),
        }
    }

    fn cap_sockaddr_parts(&mut self, op: &Operand) -> Result<(String, String), CodegenError> {
        let (val, _) = self.eval_operand(op)?;
        let ip = self.next_tmp();
        let port = self.next_tmp();
        let _ = writeln!(self.out, "  {ip} = extractvalue {{ i32, i32 }} {val}, 0");
        let _ = writeln!(self.out, "  {port} = extractvalue {{ i32, i32 }} {val}, 1");
        Ok((ip, port))
    }

    fn cap_store_result_unit(&mut self, dst: &Place, rc: &str) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, crate::emit::view::Access::Write)?;
        let Type::Enum(eid) = dst_ty else {
            return Err(CodegenError::new("expected Result enum destination"));
        };
        let ety = format!("%enum.E{}", eid.0);
        let _ = writeln!(self.out, "  store {ety} zeroinitializer, ptr {dst_ptr}");
        let is_err = self.next_tmp();
        let l_err = self.next_lbl("cap_err");
        let l_done = self.next_lbl("cap_done");
        let _ = writeln!(self.out, "  {is_err} = icmp ne i32 {rc}, 0");
        let _ = writeln!(self.out, "  br i1 {is_err}, label %{l_err}, label %{l_done}");
        let _ = writeln!(self.out, "{l_err}:");
        let tag_p = self.next_tmp();
        let pay_p = self.next_tmp();
        let rc64 = self.next_tmp();
        let _ = writeln!(self.out, "  {tag_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  store i32 1, ptr {tag_p}");
        let _ = writeln!(self.out, "  {pay_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        let _ = writeln!(self.out, "  {rc64} = sext i32 {rc} to i64");
        let _ = writeln!(self.out, "  store i64 {rc64}, ptr {pay_p}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    fn cap_store_result_scalar(
        &mut self,
        dst: &Place,
        rc: &str,
        out_slot: &str,
        ok_llvm_ty: &str,
    ) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, crate::emit::view::Access::Write)?;
        let Type::Enum(eid) = dst_ty else {
            return Err(CodegenError::new("expected Result enum destination"));
        };
        let ety = format!("%enum.E{}", eid.0);
        let _ = writeln!(self.out, "  store {ety} zeroinitializer, ptr {dst_ptr}");
        let is_err = self.next_tmp();
        let l_ok = self.next_lbl("cap_ok");
        let l_err = self.next_lbl("cap_err");
        let l_done = self.next_lbl("cap_done");
        let _ = writeln!(self.out, "  {is_err} = icmp ne i32 {rc}, 0");
        let _ = writeln!(self.out, "  br i1 {is_err}, label %{l_err}, label %{l_ok}");
        let _ = writeln!(self.out, "{l_ok}:");
        let val = self.next_tmp();
        let _ = writeln!(self.out, "  {val} = load {ok_llvm_ty}, ptr {out_slot}");
        let pay_ok = self.next_tmp();
        let _ = writeln!(self.out, "  {pay_ok} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        let word = match ok_llvm_ty {
            "i64" => val,
            "i32" => {
                let z = self.next_tmp();
                let _ = writeln!(self.out, "  {z} = zext i32 {val} to i64");
                z
            }
            "double" => {
                let b = self.next_tmp();
                let _ = writeln!(self.out, "  {b} = bitcast double {val} to i64");
                b
            }
            _ => val,
        };
        let _ = writeln!(self.out, "  store i64 {word}, ptr {pay_ok}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_err}:");
        let tag_p = self.next_tmp();
        let pay_e = self.next_tmp();
        let rc64 = self.next_tmp();
        let _ = writeln!(self.out, "  {tag_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  store i32 1, ptr {tag_p}");
        let _ = writeln!(self.out, "  {pay_e} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        let _ = writeln!(self.out, "  {rc64} = sext i32 {rc} to i64");
        let _ = writeln!(self.out, "  store i64 {rc64}, ptr {pay_e}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    fn cap_store_result_ok_writer(
        &mut self,
        dst: &Place,
        rc: &str,
        write_ok: impl FnOnce(&mut Self, &str) -> Result<(), CodegenError>,
    ) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, crate::emit::view::Access::Write)?;
        let Type::Enum(eid) = dst_ty else {
            return Err(CodegenError::new("expected Result enum destination"));
        };
        let ety = format!("%enum.E{}", eid.0);
        let _ = writeln!(self.out, "  store {ety} zeroinitializer, ptr {dst_ptr}");
        let is_err = self.next_tmp();
        let l_ok = self.next_lbl("cap_ok");
        let l_err = self.next_lbl("cap_err");
        let l_done = self.next_lbl("cap_done");
        let _ = writeln!(self.out, "  {is_err} = icmp ne i32 {rc}, 0");
        let _ = writeln!(self.out, "  br i1 {is_err}, label %{l_err}, label %{l_ok}");
        let _ = writeln!(self.out, "{l_ok}:");
        let pay_ok = self.next_tmp();
        let _ = writeln!(self.out, "  {pay_ok} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        write_ok(self, &pay_ok)?;
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_err}:");
        let tag_p = self.next_tmp();
        let pay_e = self.next_tmp();
        let rc64 = self.next_tmp();
        let _ = writeln!(self.out, "  {tag_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  store i32 1, ptr {tag_p}");
        let _ = writeln!(self.out, "  {pay_e} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        let _ = writeln!(self.out, "  {rc64} = sext i32 {rc} to i64");
        let _ = writeln!(self.out, "  store i64 {rc64}, ptr {pay_e}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    fn cap_alloc_slot(&mut self, lty: &str) -> String {
        let s = self.next_tmp();
        let _ = writeln!(self.scratch, "  {s} = alloca {lty}");
        s
    }

    fn cap_fill_byte_table(
        &mut self,
        pay_ok: &str,
        dst_enum_ty: &Type,
        ptr_slot: &str,
        len_slot: &str,
    ) -> Result<(), CodegenError> {
        let Type::Enum(eid) = dst_enum_ty else {
            return Err(CodegenError::new("expected Result<Table, E> enum"));
        };
        let Some(ok_ty) = self.m.enums[eid.0 as usize]
            .variants
            .first()
            .and_then(|v| v.payload.first())
        else {
            return Err(CodegenError::new("missing Ok payload on Result enum"));
        };
        let Type::Table(tid) = *ok_ty else {
            return Err(CodegenError::new(format!("expected Table Ok payload, got {ok_ty:?}")));
        };
        let row_lty = llvm_type(self.m, &self.m.table_types[tid.0 as usize].elem_ty);
        let data = self.next_tmp();
        let len = self.next_tmp();
        let cap32 = self.next_tmp();
        let tbl = self.next_tmp();
        let i_slot = self.cap_alloc_slot("i64");
        let _ = writeln!(self.out, "  {data} = load ptr, ptr {ptr_slot}");
        let _ = writeln!(self.out, "  {len} = load i64, ptr {len_slot}");
        let _ = writeln!(self.out, "  {cap32} = trunc i64 {len} to i32");
        let _ = writeln!(
            self.out,
            "  {tbl} = call %slime.Table @__slime_tbl{}_new(i32 {}, i32 {cap32})",
            tid.0, tid.0
        );
        let _ = writeln!(self.out, "  store %slime.Table {tbl}, ptr {pay_ok}");
        let _ = writeln!(self.out, "  store i64 0, ptr {i_slot}");
        let l_hd = self.next_lbl("cb_hd");
        let l_bd = self.next_lbl("cb_bd");
        let l_dn = self.next_lbl("cb_dn");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_hd}:");
        let iv = self.next_tmp();
        let cond = self.next_tmp();
        let _ = writeln!(self.out, "  {iv} = load i64, ptr {i_slot}");
        let _ = writeln!(self.out, "  {cond} = icmp ult i64 {iv}, {len}");
        let _ = writeln!(self.out, "  br i1 {cond}, label %{l_bd}, label %{l_dn}");
        let _ = writeln!(self.out, "{l_bd}:");
        let bp = self.next_tmp();
        let b8 = self.next_tmp();
        let bval = if row_lty == "i8" {
            let _ = writeln!(self.out, "  {bp} = getelementptr i8, ptr {data}, i64 {iv}");
            let _ = writeln!(self.out, "  {b8} = load i8, ptr {bp}");
            b8
        } else {
            let ext = self.next_tmp();
            let _ = writeln!(self.out, "  {bp} = getelementptr i8, ptr {data}, i64 {iv}");
            let _ = writeln!(self.out, "  {b8} = load i8, ptr {bp}");
            let _ = writeln!(self.out, "  {ext} = zext i8 {b8} to {row_lty}");
            ext
        };
        let _ = writeln!(
            self.out,
            "  call %slime.Handle @__slime_tbl{}_insert(ptr {pay_ok}, {row_lty} {bval})",
            tid.0
        );
        let ni = self.next_tmp();
        let _ = writeln!(self.out, "  {ni} = add i64 {iv}, 1");
        let _ = writeln!(self.out, "  store i64 {ni}, ptr {i_slot}");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_dn}:");
        Ok(())
    }

    fn cap_fill_byte_table_direct(
        &mut self,
        pay_ok: &str,
        dst_tbl_ty: &Type,
        ptr_slot: &str,
        len_slot: &str,
    ) -> Result<(), CodegenError> {
        let Type::Table(tid) = *dst_tbl_ty else {
            return Err(CodegenError::new(format!("expected Table dst, got {dst_tbl_ty:?}")));
        };
        let row_lty = llvm_type(self.m, &self.m.table_types[tid.0 as usize].elem_ty);
        let data = self.next_tmp();
        let len = self.next_tmp();
        let cap32 = self.next_tmp();
        let tbl = self.next_tmp();
        let i_slot = self.cap_alloc_slot("i64");
        let _ = writeln!(self.out, "  {data} = load ptr, ptr {ptr_slot}");
        let _ = writeln!(self.out, "  {len} = load i64, ptr {len_slot}");
        let _ = writeln!(self.out, "  {cap32} = trunc i64 {len} to i32");
        let _ = writeln!(
            self.out,
            "  {tbl} = call %slime.Table @__slime_tbl{}_new(i32 {}, i32 {cap32})",
            tid.0, tid.0
        );
        let _ = writeln!(self.out, "  store %slime.Table {tbl}, ptr {pay_ok}");
        let _ = writeln!(self.out, "  store i64 0, ptr {i_slot}");
        let l_hd = self.next_lbl("cbd_hd");
        let l_bd = self.next_lbl("cbd_bd");
        let l_dn = self.next_lbl("cbd_dn");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_hd}:");
        let iv = self.next_tmp();
        let cond = self.next_tmp();
        let _ = writeln!(self.out, "  {iv} = load i64, ptr {i_slot}");
        let _ = writeln!(self.out, "  {cond} = icmp ult i64 {iv}, {len}");
        let _ = writeln!(self.out, "  br i1 {cond}, label %{l_bd}, label %{l_dn}");
        let _ = writeln!(self.out, "{l_bd}:");
        let bp = self.next_tmp();
        let b8 = self.next_tmp();
        let _ = writeln!(self.out, "  {bp} = getelementptr i8, ptr {data}, i64 {iv}");
        let _ = writeln!(self.out, "  {b8} = load i8, ptr {bp}");
        let bval = if row_lty == "i8" {
            b8
        } else {
            let ext = self.next_tmp();
            let _ = writeln!(self.out, "  {ext} = zext i8 {b8} to {row_lty}");
            ext
        };
        let _ = writeln!(
            self.out,
            "  call %slime.Handle @__slime_tbl{}_insert(ptr {pay_ok}, {row_lty} {bval})",
            tid.0
        );
        let ni = self.next_tmp();
        let _ = writeln!(self.out, "  {ni} = add i64 {iv}, 1");
        let _ = writeln!(self.out, "  store i64 {ni}, ptr {i_slot}");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_dn}:");
        Ok(())
    }

    fn cap_store_option_bytes(
        &mut self,
        dst: &Place,
        missing_rc: &str,
        ptr_slot: &str,
        len_slot: &str,
    ) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, crate::emit::view::Access::Write)?;
        let Type::Enum(eid) = dst_ty else {
            return Err(CodegenError::new("expected Option<String> destination"));
        };
        let Some(some_ty) = self.m.enums[eid.0 as usize]
            .variants
            .get(1)
            .and_then(|v| v.payload.first())
            .cloned()
        else {
            return Err(CodegenError::new("missing Some payload on Option enum"));
        };
        let ety = format!("%enum.E{}", eid.0);
        // Slime Option tags: None = 0, Some = 1.
        let _ = writeln!(self.out, "  store {ety} zeroinitializer, ptr {dst_ptr}");
        let is_some = self.next_tmp();
        let l_some = self.next_lbl("opt_some");
        let l_done = self.next_lbl("opt_done");
        let _ = writeln!(self.out, "  {is_some} = icmp eq i32 {missing_rc}, 0");
        let _ = writeln!(self.out, "  br i1 {is_some}, label %{l_some}, label %{l_done}");
        let _ = writeln!(self.out, "{l_some}:");
        let tag_p = self.next_tmp();
        let pay_p = self.next_tmp();
        let _ = writeln!(self.out, "  {tag_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  store i32 1, ptr {tag_p}");
        let _ = writeln!(self.out, "  {pay_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        self.cap_fill_byte_table_direct(&pay_p, &some_ty, ptr_slot, len_slot)?;
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    fn cap_store_result_bytes_free(
        &mut self,
        dst: &Place,
        rc: &str,
        ptr_slot: &str,
        len_slot: &str,
        free_sym: &str,
    ) -> Result<(), CodegenError> {
        let dty = self.place_ty_for_cap(dst)?;
        self.cap_store_result_ok_writer(dst, rc, |this, pay_ok| {
            this.cap_fill_byte_table(pay_ok, &dty, ptr_slot, len_slot)?;
            let buf = this.next_tmp();
            let _ = writeln!(this.out, "  {buf} = load ptr, ptr {ptr_slot}");
            let _ = writeln!(this.out, "  call void @{free_sym}(ptr {buf})");
            Ok(())
        })
    }

    fn cap_fill_string_vec_table(
        &mut self,
        pay_ok: &str,
        dst_enum_ty: &Type,
        names_slot: &str,
        count_slot: &str,
    ) -> Result<(), CodegenError> {
        let Type::Enum(eid) = dst_enum_ty else {
            return Err(CodegenError::new("expected Result<Vec<String>, E>"));
        };
        let Some(Type::Table(outer_tid)) = self.m.enums[eid.0 as usize]
            .variants
            .first()
            .and_then(|v| v.payload.first())
        else {
            return Err(CodegenError::new("expected Table Ok payload for Vec<String>"));
        };
        let inner_ty = self.m.table_types[outer_tid.0 as usize].elem_ty.clone();
        let names = self.next_tmp();
        let count = self.next_tmp();
        let cap32 = self.next_tmp();
        let outer = self.next_tmp();
        let i_slot = self.cap_alloc_slot("i64");
        let name_p_slot = self.cap_alloc_slot("ptr");
        let name_l_slot = self.cap_alloc_slot("i64");
        let inner_slot = self.cap_alloc_slot("%slime.Table");
        let _ = writeln!(self.out, "  {names} = load ptr, ptr {names_slot}");
        let _ = writeln!(self.out, "  {count} = load i64, ptr {count_slot}");
        let _ = writeln!(self.out, "  {cap32} = trunc i64 {count} to i32");
        let _ = writeln!(
            self.out,
            "  {outer} = call %slime.Table @__slime_tbl{}_new(i32 {}, i32 {cap32})",
            outer_tid.0, outer_tid.0
        );
        let _ = writeln!(self.out, "  store %slime.Table {outer}, ptr {pay_ok}");
        let _ = writeln!(self.out, "  store i64 0, ptr {i_slot}");
        let l_hd = self.next_lbl("rd_hd");
        let l_bd = self.next_lbl("rd_bd");
        let l_dn = self.next_lbl("rd_dn");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_hd}:");
        let iv = self.next_tmp();
        let cond = self.next_tmp();
        let _ = writeln!(self.out, "  {iv} = load i64, ptr {i_slot}");
        let _ = writeln!(self.out, "  {cond} = icmp ult i64 {iv}, {count}");
        let _ = writeln!(self.out, "  br i1 {cond}, label %{l_bd}, label %{l_dn}");
        let _ = writeln!(self.out, "{l_bd}:");
        let ep = self.next_tmp();
        let np = self.next_tmp();
        let nl = self.next_tmp();
        let _ = writeln!(self.out, "  {ep} = getelementptr ptr, ptr {names}, i64 {iv}");
        let _ = writeln!(self.out, "  {np} = load ptr, ptr {ep}");
        let _ = writeln!(self.out, "  {nl} = call i64 @strlen(ptr {np})");
        let _ = writeln!(self.out, "  store ptr {np}, ptr {name_p_slot}");
        let _ = writeln!(self.out, "  store i64 {nl}, ptr {name_l_slot}");
        self.cap_fill_byte_table_direct(&inner_slot, &inner_ty, &name_p_slot, &name_l_slot)?;
        let iv_tbl = self.next_tmp();
        let _ = writeln!(self.out, "  {iv_tbl} = load %slime.Table, ptr {inner_slot}");
        let _ = writeln!(
            self.out,
            "  call %slime.Handle @__slime_tbl{}_insert(ptr {pay_ok}, %slime.Table {iv_tbl})",
            outer_tid.0
        );
        let ni = self.next_tmp();
        let _ = writeln!(self.out, "  {ni} = add i64 {iv}, 1");
        let _ = writeln!(self.out, "  store i64 {ni}, ptr {i_slot}");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_dn}:");
        let _ = writeln!(self.out, "  call void @slime_cap_fs_free_names(ptr {names}, i64 {count})");
        Ok(())
    }

    pub(crate) fn emit_native_cap_call(
        &mut self,
        cap: &str,
        method: &str,
        args: &[Operand],
        dst: Option<&Place>,
    ) -> Result<bool, CodegenError> {
        if cap == "Console" && method == "eprintln" {
            let (pp, pl) = self.cap_slice_parts(&args[0])?;
            let _ = writeln!(self.out, "  call void @__slime_eprintln_raw(ptr {pp}, i64 {pl})");
            return Ok(true);
        }
        if cap == "Db" && method == "barrier" {
            if self.fault_inject {
                let (bp, bl) = self.cap_slice_parts(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @slime_cap_db_barrier(ptr {bp}, i64 {bl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
                return Ok(true);
            }
            // Default release builds omit fault-injection barrier symbols completely.
            if let Some(d) = dst {
                let (dst_ptr, dst_ty) = self.place_address(d, crate::emit::view::Access::Write)?;
                if let Type::Enum(eid) = dst_ty {
                    let _ = writeln!(self.out, "  store %enum.E{} zeroinitializer, ptr {dst_ptr}", eid.0);
                }
            }
            return Ok(true);
        }
        let Some(sym) = native_cap_symbol(cap, method) else {
            return Ok(false);
        };
        match (cap, method) {
            ("Clock", "now_ns" | "unix_ms" | "poll_ready_timers") => {
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i64 @{sym}()");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Clock", "delta_secs") => {
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call float @{sym}()");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Clock", "sleep_until_ns" | "deadline_after_ns") => {
                let (dl, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i64 @{sym}(i64 {dl})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Clock", "is_expired") => {
                let (dl, _) = self.eval_operand(&args[0])?;
                let r8 = self.next_tmp();
                let r1 = self.next_tmp();
                let _ = writeln!(self.out, "  {r8} = call i8 @{sym}(i64 {dl})");
                let _ = writeln!(self.out, "  {r1} = icmp ne i8 {r8}, 0");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r1);
                }
            }

            ("Fs", "open") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let (mode, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, i32 {mode}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Fs", "file_read" | "file_write") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let out_n = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {bp}, i64 {bl}, ptr {out_n})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_n, "i64")?;
                }
            }
            ("Fs", "file_sync" | "file_close") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Fs", "stat") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let meta = self.cap_alloc_slot("[4 x i64]");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, ptr {meta})");
                if let Some(d) = dst {
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        let _ = writeln!(
                            this.out,
                            "  call void @llvm.memcpy.p0.p0.i64(ptr {pay_ok}, ptr {meta}, i64 32, i1 false)"
                        );
                        Ok(())
                    })?;
                }
            }
            ("Fs", "exists") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let out = self.cap_alloc_slot("i32");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, ptr {out})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out, "i32")?;
                }
            }
            ("Fs", "read_bytes") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_fs_free_buf")?;
                } else {
                    let buf = self.next_tmp();
                    let _ = writeln!(self.out, "  {buf} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_fs_free_buf(ptr {buf})");
                }
            }
            ("Fs", "rename" | "write_atomic") => {
                let (ap, al) = self.cap_slice_parts(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {ap}, i64 {al}, ptr {bp}, i64 {bl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Fs", "sync_dir" | "remove" | "mkdir_all" | "mkdir_p") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Fs", "read_dir") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let out_names = self.cap_alloc_slot("ptr");
                let out_count = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, ptr {out_names}, ptr {out_count})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        this.cap_fill_string_vec_table(pay_ok, &dty, &out_names, &out_count)
                    })?;
                } else {
                    let l_ok = self.next_lbl("rd_drop_ok");
                    let l_dn = self.next_lbl("rd_drop_dn");
                    let ok = self.next_tmp();
                    let _ = writeln!(self.out, "  {ok} = icmp eq i32 {rc}, 0");
                    let _ = writeln!(self.out, "  br i1 {ok}, label %{l_ok}, label %{l_dn}");
                    let _ = writeln!(self.out, "{l_ok}:");
                    let np = self.next_tmp();
                    let nc = self.next_tmp();
                    let _ = writeln!(self.out, "  {np} = load ptr, ptr {out_names}");
                    let _ = writeln!(self.out, "  {nc} = load i64, ptr {out_count}");
                    let _ = writeln!(self.out, "  call void @slime_cap_fs_free_names(ptr {np}, i64 {nc})");
                    let _ = writeln!(self.out, "  br label %{l_dn}");
                    let _ = writeln!(self.out, "{l_dn}:");
                }
            }

            ("Net", "tcp_listen") => {
                let (ip, port) = self.cap_sockaddr_parts(&args[0])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i32 {ip}, i32 {port}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Net", "tcp_listen_addr") => {
                let (ap, al) = self.cap_slice_parts(&args[0])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {ap}, i64 {al}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Net", "tcp_connect") => {
                let (ip, port) = self.cap_sockaddr_parts(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i32 {ip}, i32 {port}, i64 {dl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Net", "tcp_connect_host") => {
                let (hp, hl) = self.cap_slice_parts(&args[0])?;
                let (port, _) = self.eval_operand(&args[1])?;
                let (dl, _) = self.eval_operand(&args[2])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {hp}, i64 {hl}, i32 {port}, i64 {dl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Net", "tcplistener_local_addr") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_a = self.cap_alloc_slot("[2 x i32]");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_a})");
                if let Some(d) = dst {
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        let _ = writeln!(
                            this.out,
                            "  call void @llvm.memcpy.p0.p0.i64(ptr {pay_ok}, ptr {out_a}, i64 8, i1 false)"
                        );
                        Ok(())
                    })?;
                }
            }
            ("Net", "tcplistener_accept") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let out_s = self.cap_alloc_slot("i64");
                let out_a = self.cap_alloc_slot("[2 x i32]");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {dl}, ptr {out_s}, ptr {out_a})");
                if let Some(d) = dst {
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        let s = this.next_tmp();
                        let ap = this.next_tmp();
                        let _ = writeln!(this.out, "  {s} = load i64, ptr {out_s}");
                        let _ = writeln!(this.out, "  store i64 {s}, ptr {pay_ok}");
                        let _ = writeln!(this.out, "  {ap} = getelementptr i8, ptr {pay_ok}, i64 8");
                        let _ = writeln!(
                            this.out,
                            "  call void @llvm.memcpy.p0.p0.i64(ptr {ap}, ptr {out_a}, i64 8, i1 false)"
                        );
                        Ok(())
                    })?;
                }
            }
            ("Net", "tcplistener_close" | "tcpstream_shutdown_write" | "tcpstream_close") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Net", "tcpstream_read" | "tcpstream_write") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let (dl, _) = self.eval_operand(&args[2])?;
                let out_n = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {bp}, i64 {bl}, i64 {dl}, ptr {out_n})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_n, "i64")?;
                }
            }
            ("Net", "tcpstream_poll_ready") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (interest, _) = self.eval_operand(&args[1])?;
                let (dl, _) = self.eval_operand(&args[2])?;
                let out_ev = self.cap_alloc_slot("i32");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {interest}, i64 {dl}, ptr {out_ev})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_ev, "i32")?;
                }
            }

            ("Db", "open") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, i64 {dl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Db", "dbconn_prepare") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (sp, sl) = self.cap_slice_parts(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {sp}, i64 {sl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Db", "dbconn_begin_tx" | "dbstmt_query" | "dbstmt_exec") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {dl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Db", "dbconn_set_busy_deadline") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {dl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbconn_schema_version") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_v = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_v})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_v, "i64")?;
                }
            }
            ("Db", "dbconn_close" | "dbstmt_finalize" | "dbtx_commit" | "dbtx_rollback" | "dbrows_free") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbstmt_bind_i64") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (idx, _) = self.eval_operand(&args[1])?;
                let (val, _) = self.eval_operand(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {idx}, i64 {val})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbstmt_bind_f64") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (idx, _) = self.eval_operand(&args[1])?;
                let (val, _) = self.eval_operand(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {idx}, double {val})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbstmt_bind_text" | "dbstmt_bind_blob") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (idx, _) = self.eval_operand(&args[1])?;
                let (bp, bl) = self.cap_slice_parts(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {idx}, ptr {bp}, i64 {bl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbstmt_bind_null") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (idx, _) = self.eval_operand(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {idx})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbrows_col_count" | "dbrows_row_count") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Db", "dbrows_col_name") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (col, _) = self.eval_operand(&args[1])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {col}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        this.cap_fill_byte_table(pay_ok, &dty, &out_p, &out_l)
                    })?;
                }
            }
            ("Db", "dbrows_cell_type") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (row, _) = self.eval_operand(&args[1])?;
                let (col, _) = self.eval_operand(&args[2])?;
                let out_t = self.cap_alloc_slot("i32");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {row}, i32 {col}, ptr {out_t})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_t, "i32")?;
                }
            }
            ("Db", "dbrows_cell_i64") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (row, _) = self.eval_operand(&args[1])?;
                let (col, _) = self.eval_operand(&args[2])?;
                let out_v = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {row}, i32 {col}, ptr {out_v})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_v, "i64")?;
                }
            }
            ("Db", "dbrows_cell_f64") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (row, _) = self.eval_operand(&args[1])?;
                let (col, _) = self.eval_operand(&args[2])?;
                let out_v = self.cap_alloc_slot("double");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {row}, i32 {col}, ptr {out_v})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_v, "double")?;
                }
            }
            ("Db", "dbrows_cell_bytes") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (row, _) = self.eval_operand(&args[1])?;
                let (col, _) = self.eval_operand(&args[2])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {row}, i32 {col}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        this.cap_fill_byte_table(pay_ok, &dty, &out_p, &out_l)
                    })?;
                }
            }
            ("Db", "canon_json") => {
                let (ip, il) = self.cap_slice_parts(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {ip}, i64 {il}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_db_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_db_free_buf(ptr {bp})");
                }
            }
            ("Db", "dbconn_last_error_detail") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let buf = self.cap_alloc_slot("[512 x i8]");
                let out_l = self.cap_alloc_slot("i64");
                let out_p = self.cap_alloc_slot("ptr");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let _ = writeln!(self.out, "  store ptr {buf}, ptr {out_p}");
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h}, ptr {buf}, i64 512, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    let (dp, _) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.cap_fill_byte_table_direct(&dp, &dty, &out_p, &out_l)?;
                }
            }

            ("Process", "arg_count") => {
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}()");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Process", "arg") => {
                let (idx, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let _ = writeln!(self.out, "  call i32 @{sym}(i32 {idx}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    let (dp, _) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.cap_fill_byte_table_direct(&dp, &dty, &out_p, &out_l)?;
                }
            }
            ("Process", "env") => {
                let (np, nl) = self.cap_slice_parts(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {np}, i64 {nl}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_option_bytes(d, &rc, &out_p, &out_l)?;
                }
            }
            ("Process", "install_shutdown_signals") => {
                let _ = writeln!(self.out, "  call void @{sym}()");
            }
            ("Process", "shutdown_requested") => {
                let r8 = self.next_tmp();
                let r1 = self.next_tmp();
                let _ = writeln!(self.out, "  {r8} = call i8 @{sym}()");
                let _ = writeln!(self.out, "  {r1} = icmp ne i8 {r8}, 0");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r1);
                }
            }
            ("Stdio", "read_bytes") => {
                let (limit, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {limit}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_process_free_buf")?;
                } else {
                    let buf = self.next_tmp();
                    let _ = writeln!(self.out, "  {buf} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_process_free_buf(ptr {buf})");
                }
            }
            ("Stdio", "write_bytes" | "flush") => {
                let rc = self.next_tmp();
                if method == "write_bytes" {
                    let (ptr, len) = self.cap_slice_parts(&args[0])?;
                    let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {ptr}, i64 {len})");
                } else {
                    let _ = writeln!(self.out, "  {rc} = call i32 @{sym}()");
                }
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Process", "stdin_readline" | "current_dir") => {
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_option_bytes(d, &rc, &out_p, &out_l)?;
                }
                let bp = self.next_tmp();
                let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                let _ = writeln!(self.out, "  call void @slime_cap_process_free_buf(ptr {bp})");
            }
            ("Process", "exit") => {
                let (code, _) = self.eval_operand(&args[0])?;
                let _ = writeln!(self.out, "  call void @{sym}(i32 {code})");
            }

            ("Http", "parse_request" | "parse_response" | "parse_response_eof") => {
                let (rp, rl) = self.cap_slice_parts(&args[0])?;
                let (mh, _) = self.eval_operand(&args[1])?;
                let (mhb, _) = self.eval_operand(&args[2])?;
                let (mbb, _) = self.eval_operand(&args[3])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {rp}, i64 {rl}, i32 {mh}, i32 {mhb}, i32 {mbb}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Http", "encode_response") => {
                let (status, _) = self.eval_operand(&args[0])?;
                let (rsn_p, rsn_l) = self.cap_slice_parts(&args[1])?;
                let (ct_p, ct_l) = self.cap_slice_parts(&args[2])?;
                let (eh_p, eh_l) = self.cap_slice_parts(&args[3])?;
                let (bd_p, bd_l) = self.cap_slice_parts(&args[4])?;
                let (ka, _) = self.eval_operand(&args[5])?;
                let ka8 = self.next_tmp();
                let _ = writeln!(self.out, "  {ka8} = zext i1 {ka} to i8");
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(i32 {status}, ptr {rsn_p}, i64 {rsn_l}, ptr {ct_p}, i64 {ct_l}, ptr {eh_p}, i64 {eh_l}, ptr {bd_p}, i64 {bd_l}, i8 {ka8}, ptr {out_p}, ptr {out_l})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_http_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_http_free_buf(ptr {bp})");
                }
            }
            ("Http", "httpreq_method" | "httpreq_path" | "httpreq_body")
            | ("Ws", "wsframe_payload")
            | ("Tls", "tlsstream_alpn") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    let (dp, _) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.cap_fill_byte_table_direct(&dp, &dty, &out_p, &out_l)?;
                }
            }
            ("Http", "httpreq_header") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (np, nl) = self.cap_slice_parts(&args[1])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {np}, i64 {nl}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_option_bytes(d, &rc, &out_p, &out_l)?;
                }
            }
            ("Http", "httpreq_content_length" | "httpreq_consumed" | "httpreq_body_offset")
            | ("Ws", "wsframe_consumed")
            | ("Tls", "tlsserverctx_epoch") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i64 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Http", "httpreq_keep_alive" | "httpreq_chunked") | ("Ws", "wsframe_fin") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let r8 = self.next_tmp();
                let r1 = self.next_tmp();
                let _ = writeln!(self.out, "  {r8} = call i8 @{sym}(i64 {h})");
                let _ = writeln!(self.out, "  {r1} = icmp ne i8 {r8}, 0");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r1);
                }
            }
            ("Http", "httpreq_status")
            | ("Ws", "wsframe_opcode" | "wsframe_close_code")
            | ("Tls", "tlsstream_version") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Http", "httpreq_free")
            | ("Ws", "wssession_close" | "wsframe_free")
            | ("Tls", "tlsserverctx_free" | "tlsclientctx_free" | "tlsstream_shutdown" | "tlsstream_close") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }

            ("Ws", "accept_key") => {
                let (kp, kl) = self.cap_slice_parts(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {kp}, i64 {kl}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_ws_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_ws_free_buf(ptr {bp})");
                }
            }
            ("Ws", "server_upgrade") => {
                let (rp, rl) = self.cap_slice_parts(&args[0])?;
                let (mh, _) = self.eval_operand(&args[1])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {rp}, i64 {rl}, i32 {mh}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_ws_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_ws_free_buf(ptr {bp})");
                }
            }
            ("Ws", "verify_client_upgrade") => {
                let (rp, rl) = self.cap_slice_parts(&args[0])?;
                let (kp, kl) = self.cap_slice_parts(&args[1])?;
                let (mh, _) = self.eval_operand(&args[2])?;
                let out_c = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {rp}, i64 {rl}, ptr {kp}, i64 {kl}, i32 {mh}, ptr {out_c})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_c, "i64")?;
                }
            }
            ("Ws", "encode_frame") => {
                let (fin, _) = self.eval_operand(&args[0])?;
                let (op, _) = self.eval_operand(&args[1])?;
                let (pp, pl) = self.cap_slice_parts(&args[2])?;
                let (masked, _) = self.eval_operand(&args[3])?;
                let (mkey, _) = self.eval_operand(&args[4])?;
                let fin8 = self.next_tmp();
                let msk8 = self.next_tmp();
                let _ = writeln!(self.out, "  {fin8} = zext i1 {fin} to i8");
                let _ = writeln!(self.out, "  {msk8} = zext i1 {masked} to i8");
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(i8 {fin8}, i32 {op}, ptr {pp}, i64 {pl}, i8 {msk8}, i32 {mkey}, ptr {out_p}, ptr {out_l})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_ws_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_ws_free_buf(ptr {bp})");
                }
            }
            ("Ws", "decode_frame") => {
                let (bp, bl) = self.cap_slice_parts(&args[0])?;
                let (is_srv, _) = self.eval_operand(&args[1])?;
                let (max_m, _) = self.eval_operand(&args[2])?;
                let srv8 = self.next_tmp();
                let _ = writeln!(self.out, "  {srv8} = zext i1 {is_srv} to i8");
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {bp}, i64 {bl}, i8 {srv8}, i32 {max_m}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Ws", "session_open") => {
                let (mm, _) = self.eval_operand(&args[0])?;
                let (mq, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i32 {mm}, i32 {mq}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Ws", "wssession_close_frame") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (code, _) = self.eval_operand(&args[1])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {code}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_ws_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_ws_free_buf(ptr {bp})");
                }
            }

            ("Tls", "server_ctx") => {
                let (cp, cl) = self.cap_slice_parts(&args[0])?;
                let (kp, kl) = self.cap_slice_parts(&args[1])?;
                let (mv, _) = self.eval_operand(&args[2])?;
                let (ap, al) = self.cap_slice_parts(&args[3])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(ptr {cp}, i64 {cl}, ptr {kp}, i64 {kl}, i32 {mv}, ptr {ap}, i64 {al}, ptr {out_h})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Tls", "client_ctx") => {
                let (cp, cl) = self.cap_slice_parts(&args[0])?;
                let (sys, _) = self.eval_operand(&args[1])?;
                let (mv, _) = self.eval_operand(&args[2])?;
                let (ap, al) = self.cap_slice_parts(&args[3])?;
                let sys8 = self.next_tmp();
                let _ = writeln!(self.out, "  {sys8} = zext i1 {sys} to i8");
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(ptr {cp}, i64 {cl}, i8 {sys8}, i32 {mv}, ptr {ap}, i64 {al}, ptr {out_h})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Tls", "tlsserverctx_rotate") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (cp, cl) = self.cap_slice_parts(&args[1])?;
                let (kp, kl) = self.cap_slice_parts(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {cp}, i64 {cl}, ptr {kp}, i64 {kl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Tls", "tlsserverctx_accept") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (ns, _) = self.eval_operand(&args[1])?;
                let (tm, _) = self.eval_operand(&args[2])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {ns}, i32 {tm}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Tls", "tlsclientctx_connect") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (ns, _) = self.eval_operand(&args[1])?;
                let (sp, sl) = self.cap_slice_parts(&args[2])?;
                let (tm, _) = self.eval_operand(&args[3])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(i64 {h}, i64 {ns}, ptr {sp}, i64 {sl}, i32 {tm}, ptr {out_h})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Tls", "tlsstream_read" | "tlsstream_write") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let out_n = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {bp}, i64 {bl}, ptr {out_n})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_n, "i64")?;
                }
            }
            ("Tls", "tlsstream_set_timeout") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (rm, _) = self.eval_operand(&args[1])?;
                let (wm, _) = self.eval_operand(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {rm}, i32 {wm})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }

            ("Desktop", "open") => {
                let (tp, tl) = self.cap_slice_parts(&args[0])?;
                let (w, _) = self.eval_operand(&args[1])?;
                let (h, _) = self.eval_operand(&args[2])?;
                let out_w = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {tp}, i64 {tl}, i32 {w}, i32 {h}, ptr {out_w})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_w, "i64")?;
                }
            }
            ("Desktop", "desktopwindow_close" | "desktopwindow_end_frame" | "pickedfile_close" | "desktopwindow_pop_clip" | "desktopwindow_text_input_stop" | "desktopwindow_menu_commit") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_next_event") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (tm, _) = self.eval_operand(&args[1])?;
                let out_k = self.cap_alloc_slot("i32");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {tm}, ptr {out_k})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_k, "i32")?;
                }
            }
            ("Desktop", "desktopwindow_event_u32") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (fld, _) = self.eval_operand(&args[1])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}(i64 {h}, i32 {fld})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Desktop", "desktopwindow_event_f32") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (fld, _) = self.eval_operand(&args[1])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call float @{sym}(i64 {h}, i32 {fld})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Desktop", "desktopwindow_event_text") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    let (dp, _) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.cap_fill_byte_table_direct(&dp, &dty, &out_p, &out_l)?;
                }
                let bp = self.next_tmp();
                let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                let _ = writeln!(self.out, "  call void @slime_cap_desktop_free_buf(ptr {bp})");
            }
            ("Desktop", "desktopwindow_get_size" | "desktopwindow_begin_frame") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_v = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_v})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_v, "i64")?;
                }
            }
            ("Desktop", "desktopwindow_clipboard_get") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_desktop_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_desktop_free_buf(ptr {bp})");
                }
            }
            ("Desktop", "desktopwindow_clipboard_set") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (tp, tl) = self.cap_slice_parts(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {tp}, i64 {tl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_open_file_dialog" | "desktopwindow_save_file_dialog") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (np, nl) = self.cap_slice_parts(&args[1])?;
                let (fp, fl) = self.cap_slice_parts(&args[2])?;
                let out_f = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {np}, i64 {nl}, ptr {fp}, i64 {fl}, ptr {out_f})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_f, "i64")?;
                }
            }
            ("Desktop", "pickedfile_read") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (off, _) = self.eval_operand(&args[1])?;
                let (lim, _) = self.eval_operand(&args[2])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {off}, i64 {lim}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_desktop_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_desktop_free_buf(ptr {bp})");
                }
            }
            ("Desktop", "pickedfile_write") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let out_w = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {bp}, i64 {bl}, ptr {out_w})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_w, "i64")?;
                }
            }
            ("Desktop", "desktopwindow_clear_color") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (c, _) = self.eval_operand(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_fill_rect") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (x, _) = self.eval_operand(&args[1])?;
                let (y, _) = self.eval_operand(&args[2])?;
                let (w, _) = self.eval_operand(&args[3])?;
                let (ht, _) = self.eval_operand(&args[4])?;
                let (rad, _) = self.eval_operand(&args[5])?;
                let (c, _) = self.eval_operand(&args[6])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {x}, float {y}, float {w}, float {ht}, float {rad}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_stroke_rect") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (x, _) = self.eval_operand(&args[1])?;
                let (y, _) = self.eval_operand(&args[2])?;
                let (w, _) = self.eval_operand(&args[3])?;
                let (ht, _) = self.eval_operand(&args[4])?;
                let (th, _) = self.eval_operand(&args[5])?;
                let (rad, _) = self.eval_operand(&args[6])?;
                let (c, _) = self.eval_operand(&args[7])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {x}, float {y}, float {w}, float {ht}, float {th}, float {rad}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_draw_line") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (x0, _) = self.eval_operand(&args[1])?;
                let (y0, _) = self.eval_operand(&args[2])?;
                let (x1, _) = self.eval_operand(&args[3])?;
                let (y1, _) = self.eval_operand(&args[4])?;
                let (th, _) = self.eval_operand(&args[5])?;
                let (c, _) = self.eval_operand(&args[6])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {x0}, float {y0}, float {x1}, float {y1}, float {th}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_fill_circle") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (cx, _) = self.eval_operand(&args[1])?;
                let (cy, _) = self.eval_operand(&args[2])?;
                let (rad, _) = self.eval_operand(&args[3])?;
                let (c, _) = self.eval_operand(&args[4])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {cx}, float {cy}, float {rad}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_push_clip" | "desktopwindow_text_input_start") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (x, _) = self.eval_operand(&args[1])?;
                let (y, _) = self.eval_operand(&args[2])?;
                let (w, _) = self.eval_operand(&args[3])?;
                let (ht, _) = self.eval_operand(&args[4])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {x}, float {y}, float {w}, float {ht})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_text_width") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (tp, tl) = self.cap_slice_parts(&args[1])?;
                let (px, _) = self.eval_operand(&args[2])?;
                let (fl, _) = self.eval_operand(&args[3])?;
                let width = self.next_tmp();
                let _ = writeln!(self.out, "  {width} = call float @{sym}(i64 {h}, ptr {tp}, i64 {tl}, float {px}, i32 {fl})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &width);
                }
            }
            ("Desktop", "desktopwindow_draw_text") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (tp, tl) = self.cap_slice_parts(&args[1])?;
                let (x, _) = self.eval_operand(&args[2])?;
                let (y, _) = self.eval_operand(&args[3])?;
                let (px, _) = self.eval_operand(&args[4])?;
                let (c, _) = self.eval_operand(&args[5])?;
                let (fl, _) = self.eval_operand(&args[6])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {tp}, i64 {tl}, float {x}, float {y}, float {px}, i32 {c}, i32 {fl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_a11y_begin" | "desktopwindow_menu_begin") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h})");
            }
            ("Desktop", "desktopwindow_a11y_push") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (id, _) = self.eval_operand(&args[1])?;
                let (pid, _) = self.eval_operand(&args[2])?;
                let (role, _) = self.eval_operand(&args[3])?;
                let (fl, _) = self.eval_operand(&args[4])?;
                let (np, nl) = self.cap_slice_parts(&args[5])?;
                let (vp, vl) = self.cap_slice_parts(&args[6])?;
                let (x, _) = self.eval_operand(&args[7])?;
                let (y, _) = self.eval_operand(&args[8])?;
                let (w, _) = self.eval_operand(&args[9])?;
                let (ht, _) = self.eval_operand(&args[10])?;
                let (ss, _) = self.eval_operand(&args[11])?;
                let (se, _) = self.eval_operand(&args[12])?;
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h}, i64 {id}, i64 {pid}, i32 {role}, i32 {fl}, ptr {np}, i64 {nl}, ptr {vp}, i64 {vl}, float {x}, float {y}, float {w}, float {ht}, i32 {ss}, i32 {se})");
            }
            ("Desktop", "desktopwindow_a11y_commit") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (fid, _) = self.eval_operand(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {fid})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_menu_push") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (id, _) = self.eval_operand(&args[1])?;
                let (pid, _) = self.eval_operand(&args[2])?;
                let (lp, ll) = self.cap_slice_parts(&args[3])?;
                let (sp, sl) = self.cap_slice_parts(&args[4])?;
                let (fl, _) = self.eval_operand(&args[5])?;
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h}, i64 {id}, i64 {pid}, ptr {lp}, i64 {ll}, ptr {sp}, i64 {sl}, i32 {fl})");
            }
            _ => {
                let _ = TrapCode::MissingCapability;
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn place_ty_for_cap(&self, dst: &Place) -> Result<Type, CodegenError> {
        slime_mir::place_type(self.m, self.f, dst)
            .map(|(t, _)| t)
            .map_err(|e| CodegenError::new(format!("capability dst type error: {e}")))
    }
}
