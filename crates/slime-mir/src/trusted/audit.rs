//! Exact per-program trusted-primitive reachability auditing (`slime audit --trusted`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;

use crate::ir::{
    BinOp, MirIntrinsic, Module, Rvalue, Statement, Terminator,
};
use crate::types::FuncId;

use super::{
    RuntimeLineCounts, TrustedPrimitive, TRUSTED_C_CORE_BUDGET_LINES,
    TRUSTED_C_CORE_RATCHET_LINES, TRUSTED_C_FULL_RUNTIME_RATCHET_LINES,
};

/// One trusted primitive depended on by an audited program, with provenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedAuditEntry {
    pub id: String,
    pub service: String,
    pub tier: String,
    pub symbol: String,
    pub ownership: String,
    pub errors: String,
    pub threads: String,
    pub wrapper_checks: String,
    pub proof_or_test: String,
    pub witness: String,
    pub reasons: Vec<String>,
}

/// Complete report emitted by `slime audit --trusted`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedAuditReport {
    pub program: String,
    pub analysis_mode: String,
    pub analysis_warning: Option<String>,
    pub line_counts_source: String,
    pub core_c_budget_lines: usize,
    pub core_c_lines: usize,
    pub full_runtime_c_lines: usize,
    pub services_used: Vec<String>,
    pub dependency_count: usize,
    pub trusted_primitives: Vec<TrustedAuditEntry>,
    pub unregistered_externs: Vec<String>,
    pub declassifications: Vec<String>,
}

impl TrustedAuditReport {
    pub fn with_line_counts(mut self, counts: RuntimeLineCounts) -> Self {
        self.line_counts_source = "measured".to_owned();
        self.core_c_budget_lines = counts.core_budget_lines;
        self.core_c_lines = counts.core_hand_lines;
        self.full_runtime_c_lines = counts.full_runtime_hand_lines;
        self
    }

    pub fn with_warning(mut self, warning: String) -> Self {
        self.analysis_warning = Some(warning);
        self
    }

    pub fn with_declassifications(mut self, declassifications: Vec<String>) -> Self {
        self.declassifications = declassifications;
        self
    }
}

/// Returns the capability symbol prefix used when falling back to AST `uses` scanning.
pub fn capability_symbol_prefix(cap: &str) -> Option<&'static str> {
    let base = cap.rsplit('.').next().unwrap_or(cap);
    match base {
        "Clock" => Some("slime_cap_clock_"),
        "Fs" => Some("slime_cap_fs_"),
        "Net" => Some("slime_cap_net_"),
        "Db" => Some("slime_cap_db_"),
        "Stdio" | "Process" => Some("slime_cap_process_"),
        "Http" => Some("slime_cap_http_"),
        "Ws" => Some("slime_cap_ws_"),
        "Tls" => Some("slime_cap_tls_"),
        "Desktop" => Some("slime_cap_desktop_"),
        _ => None,
    }
}

/// Builds a [`TrustedAuditReport`] from reachable symbol -> reasons maps.
pub fn audit_from_symbols(
    program: &str,
    analysis_mode: &str,
    inventory: &[TrustedPrimitive],
    symbol_reasons: BTreeMap<String, BTreeSet<String>>,
    unregistered_externs: BTreeSet<String>,
) -> Result<TrustedAuditReport, String> {
    let mut by_sym: BTreeMap<&str, Vec<&TrustedPrimitive>> = BTreeMap::new();
    for entry in inventory {
        by_sym.entry(entry.symbol.as_str()).or_default().push(entry);
    }

    let mut matched = Vec::new();
    let mut services = BTreeSet::new();
    let mut unknown = unregistered_externs;

    for (sym, reasons) in symbol_reasons {
        let Some(entries) = by_sym.get(sym.as_str()) else {
            unknown.insert(sym);
            continue;
        };
        for entry in entries {
            services.insert(entry.service.clone());
            matched.push(TrustedAuditEntry {
                id: entry.id.clone(),
                service: entry.service.clone(),
                tier: entry.tier.as_str().to_owned(),
                symbol: entry.symbol.clone(),
                ownership: entry.ownership.clone(),
                errors: entry.errors.clone(),
                threads: entry.threads.clone(),
                wrapper_checks: entry.wrapper_checks.clone(),
                proof_or_test: entry.proof_or_test.clone(),
                witness: entry.witness.clone(),
                reasons: reasons.iter().cloned().collect(),
            });
        }
    }
    matched.sort_by(|a, b| a.service.cmp(&b.service).then_with(|| a.symbol.cmp(&b.symbol)).then_with(|| a.id.cmp(&b.id)));

    Ok(TrustedAuditReport {
        program: program.to_owned(),
        analysis_mode: analysis_mode.to_owned(),
        analysis_warning: None,
        line_counts_source: "ratchet_ceiling".to_owned(),
        core_c_budget_lines: TRUSTED_C_CORE_BUDGET_LINES,
        core_c_lines: TRUSTED_C_CORE_RATCHET_LINES,
        full_runtime_c_lines: TRUSTED_C_FULL_RUNTIME_RATCHET_LINES,
        services_used: services.into_iter().collect(),
        dependency_count: matched.len(),
        trusted_primitives: matched,
        unregistered_externs: unknown.into_iter().collect(),
        declassifications: Vec::new(),
    })
}

/// Computes exact trusted-primitive dependencies by walking reachable MIR from
/// `module.entry` (or all non-test functions if no entry exists).
pub fn audit_mir_module(
    program: &str,
    module: &Module,
    inventory: &[TrustedPrimitive],
) -> Result<TrustedAuditReport, String> {
    let mut sym_reasons: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unknown_externs = BTreeSet::new();
    let inventory_syms: BTreeSet<&str> = inventory.iter().map(|p| p.symbol.as_str()).collect();

    let mut add = |sym: &str, reason: String| {
        sym_reasons.entry(sym.to_owned()).or_default().insert(reason);
    };

    let reachable = reachable_functions(module);
    let mut has_user_calls = false;
    let mut has_trap_site = false;

    for fid in &reachable {
        let Some(func) = module.functions.get(fid.index()) else {
            continue;
        };
        let fn_name = func.name.as_str();

        if let Some(eid) = func.extern_c {
            if let Some(ext) = module.extern_fns.get(eid.index()) {
                let reason = format!("fn:{fn_name} -> extern \"c\" {}", ext.symbol);
                if inventory_syms.contains(ext.symbol.as_str()) {
                    add(&ext.symbol, reason);
                } else {
                    unknown_externs.insert(format!("{} ({reason})", ext.symbol));
                }
            }
        }

        if let Some(intr) = &func.intrinsic {
            record_intrinsic(intr, fn_name, module, &inventory_syms, &mut add, &mut unknown_externs);
        }

        for bb in &func.blocks {
            for stmt in &bb.stmts {
                match stmt {
                    Statement::Assert { .. } => {
                        has_trap_site = true;
                        add("slime_trap_site", format!("fn:{fn_name} -> Assert"));
                    }
                    Statement::CapabilityCall { cap, method, .. } => {
                        if let Some(sym) = cap_symbol(cap.as_str(), method.as_str()) {
                            add(sym, format!("fn:{fn_name} -> {cap}.{method}"));
                            for helper in cap_helper_symbols(sym) {
                                add(helper, format!("fn:{fn_name} -> {cap}.{method} (helper)"));
                            }
                        } else {
                            unknown_externs.insert(format!("capability:{cap}.{method} (fn:{fn_name})"));
                        }
                    }
                    Statement::Assign { rvalue, .. } => match rvalue {
                        Rvalue::Alloc { .. }
                        | Rvalue::TableNew { .. }
                        | Rvalue::ColumnsNew { .. }
                        | Rvalue::TableInsert { .. } => {
                            add("slime_alloc", format!("fn:{fn_name} -> heap alloc"));
                            add("slime_free", format!("fn:{fn_name} -> heap drop"));
                        }
                        Rvalue::BinaryOp {
                            op:
                                BinOp::CheckedAdd
                                | BinOp::CheckedSub
                                | BinOp::CheckedMul
                                | BinOp::CheckedDiv
                                | BinOp::CheckedRem
                                | BinOp::Shl
                                | BinOp::Shr,
                            ..
                        }
                        | Rvalue::Cast { .. }
                        | Rvalue::Subslice { .. }
                        | Rvalue::SliceOffset { .. }
                        | Rvalue::TableGet { .. }
                        | Rvalue::TableGetMut { .. }
                        | Rvalue::TableGetAt { .. }
                        | Rvalue::ColumnsGetAt { .. } => {
                            has_trap_site = true;
                            add("slime_trap_site", format!("fn:{fn_name} -> checked op"));
                        }
                        _ => {}
                    },
                    Statement::TableReserve { .. } | Statement::ColumnsReserve { .. } | Statement::ColumnsPush { .. } => {
                        add("slime_alloc", format!("fn:{fn_name} -> growable alloc"));
                        add("slime_free", format!("fn:{fn_name} -> growable drop"));
                    }
                    Statement::TablePairMut { .. }
                    | Statement::TableForEachPairMut { .. }
                    | Statement::TableSet { .. }
                    | Statement::TableSetAt { .. }
                    | Statement::ColumnsSetAt { .. } => {
                        has_trap_site = true;
                        add("slime_trap_site", format!("fn:{fn_name} -> checked collection op"));
                    }
                    _ => {}
                }
            }
            match &bb.terminator {
                Terminator::Call { .. } => has_user_calls = true,
                Terminator::Trap { .. } => {
                    has_trap_site = true;
                    add("slime_trap_site", format!("fn:{fn_name} -> Trap"));
                }
                _ => {}
            }
        }
    }

    if has_trap_site {
        add("slime_trap_name", "trap diagnostics runtime".to_owned());
        add("slime_set_trap_site_id", "trap site tracking runtime".to_owned());
    }
    if has_user_calls && has_trap_site {
        add("slime_frame_push", "call-stack frame tracking".to_owned());
        add("slime_frame_set_site", "call-stack frame tracking".to_owned());
        add("slime_frame_restore", "call-stack frame tracking".to_owned());
    }

    audit_from_symbols(program, "mir_reachable", inventory, sym_reasons, unknown_externs)
}

fn record_intrinsic(
    intr: &MirIntrinsic,
    fn_name: &str,
    module: &Module,
    inventory_syms: &BTreeSet<&str>,
    add: &mut impl FnMut(&str, String),
    unknown_externs: &mut BTreeSet<String>,
) {
    match intr {
        MirIntrinsic::ExternCall { extern_id, .. } => {
            if let Some(ext) = module.extern_fns.get(extern_id.index()) {
                let reason = format!("fn:{fn_name} -> ExternCall {}", ext.symbol);
                if inventory_syms.contains(ext.symbol.as_str()) {
                    add(&ext.symbol, reason);
                } else {
                    unknown_externs.insert(format!("{} ({reason})", ext.symbol));
                }
            }
        }
        MirIntrinsic::SharedNew { .. }
        | MirIntrinsic::WeakDowngrade { .. }
        | MirIntrinsic::FatPtrMake { owned: true, .. } => {
            add("slime_alloc", format!("fn:{fn_name} -> owning intrinsic"));
            add("slime_free", format!("fn:{fn_name} -> owning intrinsic"));
        }
        MirIntrinsic::AtomicU64New | MirIntrinsic::AtomicBoolNew => {
            add("slime_alloc", format!("fn:{fn_name} -> atomic cell"));
            add("slime_free", format!("fn:{fn_name} -> atomic cell"));
        }
        MirIntrinsic::ChanNew { .. } | MirIntrinsic::ChanNewRendezvous { .. } => {
            add("slime_chan_create", format!("fn:{fn_name} -> ChanNew"));
        }
        MirIntrinsic::ChanSend { .. }
        | MirIntrinsic::ChanTrySendOwned { .. }
        | MirIntrinsic::ChanSendWait { .. } => {
            add("slime_chan_send", format!("fn:{fn_name} -> ChanSend"));
        }
        MirIntrinsic::ChanRecv { .. }
        | MirIntrinsic::ChanTryRecv { .. }
        | MirIntrinsic::ChanRecvState { .. }
        | MirIntrinsic::ChanRecvWait { .. } => {
            add("slime_chan_recv", format!("fn:{fn_name} -> ChanRecv"));
        }
        MirIntrinsic::ChanClose => add("slime_chan_close", format!("fn:{fn_name} -> ChanClose")),
        MirIntrinsic::ChanStat => add("slime_chan_get_stats", format!("fn:{fn_name} -> ChanStat")),
        MirIntrinsic::ChanDrop => add("slime_chan_destroy", format!("fn:{fn_name} -> ChanDrop")),
        MirIntrinsic::LockNew { .. } => add("slime_lock_create", format!("fn:{fn_name} -> LockNew")),
        MirIntrinsic::LockAcquire => add("slime_lock_acquire", format!("fn:{fn_name} -> LockAcquire")),
        MirIntrinsic::LockRelease => add("slime_lock_release", format!("fn:{fn_name} -> LockRelease")),
        MirIntrinsic::LockWith { .. } => {
            add("slime_lock_acquire", format!("fn:{fn_name} -> LockWith"));
            add("slime_lock_release", format!("fn:{fn_name} -> LockWith"));
        }
        MirIntrinsic::LockSet { .. } => {
            add("slime_lock_acquire", format!("fn:{fn_name} -> LockSet"));
            add("slime_lock_release", format!("fn:{fn_name} -> LockSet"));
        }
        MirIntrinsic::LockDrop { .. } => add("slime_lock_destroy", format!("fn:{fn_name} -> LockDrop")),
        MirIntrinsic::LockClone | MirIntrinsic::LockRefCount
        | MirIntrinsic::FatPtrClone { .. }
        | MirIntrinsic::OnceLockNew { .. } | MirIntrinsic::OnceLockClone { .. } | MirIntrinsic::OnceLockDrop { .. }
        | MirIntrinsic::OnceLockIsInit { .. } | MirIntrinsic::OnceLockBegin { .. } | MirIntrinsic::OnceLockCommit { .. }
        | MirIntrinsic::OnceLockAbort { .. } | MirIntrinsic::OnceLockRead { .. } => {}
        MirIntrinsic::TaskScopeStat => {
            add("slime_task_scope_stat", format!("fn:{fn_name} -> TaskScopeStat"));
        }
        MirIntrinsic::TaskScopeRun { .. }
        | MirIntrinsic::TaskScopeNew
        | MirIntrinsic::TaskScopeSetLimit
        | MirIntrinsic::TaskScopeSetDeadline
        | MirIntrinsic::TaskScopeCancel
        | MirIntrinsic::ChanSelectWait
        | MirIntrinsic::TaskSpawn { .. }
        | MirIntrinsic::TaskScopeJoin => {
            add("slime_task_pool_create", format!("fn:{fn_name} -> tasks"));
            add("slime_task_spawn", format!("fn:{fn_name} -> tasks"));
            add("slime_task_pool_join", format!("fn:{fn_name} -> tasks"));
        }
        MirIntrinsic::ParForReduce { .. } => {
            add("slime_par_for_reduce", format!("fn:{fn_name} -> ParForReduce"));
        }
        MirIntrinsic::NetWait { .. } => {
            add("slime_cap_net_wait", format!("fn:{fn_name} -> NetWait"));
            add("slime_task_pool_wait_fds", format!("fn:{fn_name} -> NetWait"));
        }
        _ => {}
    }
}

fn reachable_functions(module: &Module) -> BTreeSet<FuncId> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let push = |fid: FuncId, visited: &mut BTreeSet<FuncId>, queue: &mut VecDeque<FuncId>| {
        if fid.index() < module.functions.len() && visited.insert(fid) {
            queue.push_back(fid);
        }
    };

    let non_test_entries: Vec<FuncId> = module
        .entry_points
        .iter()
        .copied()
        .filter(|fid| {
            module
                .functions
                .get(fid.index())
                .is_some_and(|f| !crate::release::is_test_or_dev_fn(f))
        })
        .collect();
    if !non_test_entries.is_empty() {
        for entry in non_test_entries {
            push(entry, &mut visited, &mut queue);
        }
    } else {
        for f in &module.functions {
            if !crate::release::is_test_or_dev_fn(f) {
                push(f.id, &mut visited, &mut queue);
            }
        }
    }

    while let Some(fid) = queue.pop_front() {
        let Some(func) = module.functions.get(fid.index()) else {
            continue;
        };
        func.visit_func_ids(|target| push(target, &mut visited, &mut queue));
        if let Some(MirIntrinsic::FatPtrMake { vtable, .. }) = func.intrinsic.as_ref() {
            if let Some(vt) = module.vtables.get(vtable.index()) {
                for m in &vt.methods {
                    push(*m, &mut visited, &mut queue);
                }
                if let Some(d) = vt.drop_fn {
                    push(d, &mut visited, &mut queue);
                }
            }
        }
    }
    visited
}

fn cap_symbol(cap: &str, method: &str) -> Option<&'static str> {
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
        // One Rust FFI trust boundary owns the H3 exports, including
        // the paired output deallocator. The report retains each caller.
        ("Net", "h3_listen" | "h3_address" | "h3_connect" | "h3_accept" | "h3_open"
            | "h3_open_deadline" | "h3_receive" | "h3_receive_deadline" | "h3_response"
            | "h3_respond" | "h3_write" | "h3_finish" | "h3_head" | "h3_read" | "h3_trailers"
            | "h3_close") => "slime_net_ffi_exports",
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
        ("Net", "internal_stream_fd") => "slime_cap_net_internal_stream_fd",
        ("Net", "wait") => "slime_cap_net_wait",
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
        ("Db", "barrier") => "slime_cap_db_barrier",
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

fn cap_helper_symbols(sym: &str) -> &'static [&'static str] {
    match sym {
        "slime_cap_fs_read_bytes" => &["slime_cap_fs_free_buf"],
        "slime_cap_fs_read_dir" => &["slime_cap_fs_free_names"],
        "slime_cap_db_canon_json" => &["slime_cap_db_free_buf"],
        "slime_cap_process_arg_count"
        | "slime_cap_process_arg"
        | "slime_cap_process_env" => &["slime_cap_process_init"],
        "slime_cap_process_current_dir" => &["slime_cap_process_init", "slime_cap_process_free_buf"],
        "slime_cap_process_read_bytes"
        | "slime_cap_process_stdin_readline" => &["slime_cap_process_free_buf"],
        "slime_cap_http_encode_response" => &["slime_cap_http_free_buf"],
        "slime_cap_ws_accept_key"
        | "slime_cap_ws_server_upgrade"
        | "slime_cap_ws_encode_frame"
        | "slime_cap_ws_wssession_close_frame" => &["slime_cap_ws_free_buf"],
        "slime_cap_desktop_event_text"
        | "slime_cap_desktop_clipboard_get"
        | "slime_cap_desktop_file_display_name"
        | "slime_cap_desktop_file_read" => &["slime_cap_desktop_free_buf"],
        _ => &[],
    }
}

pub fn format_trusted_human(report: &TrustedAuditReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Slime Trusted Primitive Audit ({}, mode={})",
        report.program, report.analysis_mode
    );
    if let Some(warn) = &report.analysis_warning {
        let _ = writeln!(out, "Warning: {warn}");
    }
    let _ = writeln!(
        out,
        "Dependencies: {} | services: [{}] | core C ({}): {} / {} lines | full runtime C: {} lines",
        report.dependency_count,
        report.services_used.join(", "),
        report.line_counts_source,
        report.core_c_lines,
        report.core_c_budget_lines,
        report.full_runtime_c_lines
    );
    for entry in &report.trusted_primitives {
        let _ = writeln!(
            out,
            "  [{}] {}:{}  proof={}#{}  why={}",
            entry.tier,
            entry.service,
            entry.symbol,
            entry.proof_or_test,
            entry.witness,
            entry.reasons.join("; ")
        );
    }
    if !report.declassifications.is_empty() {
        let _ = writeln!(
            out,
            "Secret declassifications ({}):",
            report.declassifications.len()
        );
        for site in &report.declassifications {
            let _ = writeln!(out, "  [declassify] {site}");
        }
    }
    if !report.unregistered_externs.is_empty() {
        let _ = writeln!(
            out,
            "Unregistered externs ({}): {}",
            report.unregistered_externs.len(),
            report.unregistered_externs.join(", ")
        );
    }
    out
}

pub fn format_trusted_json(report: &TrustedAuditReport) -> String {
    let mut out = String::from("{\n");
    let _ = writeln!(out, "  \"schema_version\": 1,");
    let _ = writeln!(out, "  \"program\": \"{}\",", json_escape(&report.program));
    let _ = writeln!(out, "  \"analysis_mode\": \"{}\",", json_escape(&report.analysis_mode));
    match &report.analysis_warning {
        Some(w) => {
            let _ = writeln!(out, "  \"analysis_warning\": \"{}\",", json_escape(w));
        }
        None => {
            let _ = writeln!(out, "  \"analysis_warning\": null,");
        }
    }
    let _ = writeln!(out, "  \"line_counts_source\": \"{}\",", json_escape(&report.line_counts_source));
    let _ = writeln!(out, "  \"core_c_budget_lines\": {},", report.core_c_budget_lines);
    let _ = writeln!(out, "  \"core_c_lines\": {},", report.core_c_lines);
    let _ = writeln!(out, "  \"full_runtime_c_lines\": {},", report.full_runtime_c_lines);
    let _ = writeln!(out, "  \"dependency_count\": {},", report.dependency_count);
    write_str_list(&mut out, "services_used", &report.services_used);
    out.push_str("  \"trusted_primitives\": [");
    for (i, e) in report.trusted_primitives.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("\n    {\n");
        let _ = writeln!(out, "      \"id\": \"{}\",", json_escape(&e.id));
        let _ = writeln!(out, "      \"service\": \"{}\",", json_escape(&e.service));
        let _ = writeln!(out, "      \"tier\": \"{}\",", json_escape(&e.tier));
        let _ = writeln!(out, "      \"symbol\": \"{}\",", json_escape(&e.symbol));
        let _ = writeln!(out, "      \"ownership\": \"{}\",", json_escape(&e.ownership));
        let _ = writeln!(out, "      \"errors\": \"{}\",", json_escape(&e.errors));
        let _ = writeln!(out, "      \"threads\": \"{}\",", json_escape(&e.threads));
        let _ = writeln!(out, "      \"wrapper_checks\": \"{}\",", json_escape(&e.wrapper_checks));
        let _ = writeln!(out, "      \"proof_or_test\": \"{}\",", json_escape(&e.proof_or_test));
        let _ = writeln!(out, "      \"witness\": \"{}\",", json_escape(&e.witness));
        out.push_str("      \"reasons\": [");
        for (ri, r) in e.reasons.iter().enumerate() {
            if ri > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "\"{}\"", json_escape(r));
        }
        out.push_str("]\n    }");
    }
    if !report.trusted_primitives.is_empty() {
        out.push_str("\n  ");
    }
    out.push_str("],\n");
    out.push_str("  \"unregistered_externs\": [");
    for (i, u) in report.unregistered_externs.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "\"{}\"", json_escape(u));
    }
    out.push_str("],\n");
    out.push_str("  \"declassifications\": [");
    for (i, d) in report.declassifications.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "\"{}\"", json_escape(d));
    }
    out.push_str("]\n}\n");
    out
}

fn write_str_list(out: &mut String, key: &str, items: &[String]) {
    let _ = write!(out, "  \"{key}\": [");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "\"{}\"", json_escape(item));
    }
    out.push_str("],\n");
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}
