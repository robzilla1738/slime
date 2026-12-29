//! Shared process-control helpers for integration tests that exercise
//! graceful shutdown of standalone native servers.

use std::process::{Child, Command};

/// Put a spawned server into its own process group on Windows so a console
/// control event can be delivered to it without also interrupting the test
/// process.
pub fn isolate_process_group(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Deliver the platform's graceful termination signal: SIGTERM on Unix and
/// CTRL_BREAK_EVENT on Windows (handled by Process.install_shutdown_signals).
pub fn request_graceful_shutdown(child: &Child) {
    #[cfg(windows)]
    {
        extern "system" {
            fn GenerateConsoleCtrlEvent(
                dw_ctrl_event: u32,
                dw_process_group_id: u32,
            ) -> i32;
        }
        const CTRL_BREAK_EVENT: u32 = 1;
        let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) };
        assert!(
            ok != 0,
            "GenerateConsoleCtrlEvent failed: {}",
            std::io::Error::last_os_error()
        );
    }
    #[cfg(not(windows))]
    {
        let status = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .expect("send SIGTERM");
        assert!(status.success(), "kill -TERM failed: {status:?}");
    }
}
