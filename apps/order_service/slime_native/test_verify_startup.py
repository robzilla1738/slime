"""W5 timeout controls, with no service or clock waits."""

import subprocess
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import verify_startup as startup

BINARY = Path("out/service/main")
TRACE = (
    b"slime-startup main\nslime-startup main\nslime-startup private\n"
    b"slime-startup worker\nprivate\xff\nslime-startup db_open"
)


class StartupTests(unittest.TestCase):
    def test_complete_allowlisted_lines_only(self):
        self.assertEqual(startup.progress(TRACE), "main,worker")
        self.assertEqual(startup.progress(None), "none observed")
        self.assertEqual(startup.progress(b"x" * 4096 + b"\n" + TRACE), "none observed")
        with self.assertRaisesRegex(AssertionError, "sequence"):
            startup.check_steps(TRACE, ["main", "worker"])

    def test_rejection_timeout(self):
        for event in ("config_send_failed", "writer_not_ready", "missing_db_arg", "listen_failed"):
            expired = subprocess.TimeoutExpired("private", 5, stderr=TRACE)
            with (
                self.subTest(event=event),
                patch.object(startup.subprocess, "run", side_effect=expired) as run,
            ):
                with self.assertRaises(TimeoutError) as error:
                    startup.rejected(BINARY, event, ["main"])
                run.assert_called_once()
                self.assertEqual(run.call_args.kwargs["timeout"], 5)
                self.assertEqual(
                    str(error.exception),
                    f"W5 {event} timed out after 5s during rejection (candidate-reported startup steps: main,worker)",
                )

    def test_rejection_success(self):
        result = subprocess.CompletedProcess(
            [], 1, b"", b'slime-startup main\n{"event":"config_send_failed"}\n'
        )
        with patch.object(startup.subprocess, "run", return_value=result):
            outcome = startup.rejected(BINARY, "config_send_failed", ["main"])
        self.assertEqual(
            outcome, {"exit": 1, "stdout": "", "steps": ["main"], "events": [{"event": "config_send_failed"}]}
        )

    @patch.object(startup.os, "read", return_value=b'{"port":')
    @patch.object(startup.select, "select", return_value=([1], [], []))
    @patch.object(startup, "monotonic", side_effect=[20, 20, 25])
    def test_partial_line_never_resets_deadline(self, clock, poll, read):
        with self.assertRaises(TimeoutError):
            startup.listener_port(Mock())
        poll.assert_called_once()
        self.assertEqual(poll.call_args.args[-1], 5)
        read.assert_called_once()

    @patch.object(startup.os, "set_blocking")
    @patch.object(startup, "listener_port")
    @patch.object(startup.http.client, "HTTPConnection")
    @patch.object(startup.subprocess, "Popen")
    def test_healthy_timeouts(self, launch, connection, listener, blocking):
        child = launch.return_value.__enter__.return_value
        child.stderr.read.return_value = TRACE
        listener.return_value = 4000
        for phase in ("listener", "import", "shutdown"):
            launch.reset_mock()
            listener.side_effect = TimeoutError("private") if phase == "listener" else None
            response = connection.return_value.getresponse
            response.side_effect = TimeoutError("private") if phase == "import" else None
            response.return_value.status = 200
            response.return_value.read.return_value = b'{"req_id":"A","decisions":[1],"total_cents":"7"}'
            child.communicate.side_effect = subprocess.TimeoutExpired("private", 5, stderr=TRACE)
            with self.subTest(phase=phase), self.assertRaises(TimeoutError) as error:
                startup.healthy(BINARY, "restart")
            self.assertEqual(
                str(error.exception),
                f"W5 restart timed out after 5s during {phase} (candidate-reported startup steps: main,worker)",
            )
            launch.assert_called_once()
            child.kill.assert_called_once()
        child.communicate.assert_called_once_with(timeout=5)
        self.assertEqual(connection.call_args.kwargs["timeout"], 5)
        self.assertEqual(blocking.call_count, 2)

        child.communicate.side_effect = None
        child.communicate.return_value = (
            b"",
            b"".join(f"slime-startup {step}\n".encode() for step in startup.STEPS),
        )
        child.returncode = 0
        launch.reset_mock()
        outcome = startup.healthy(BINARY, "initial")
        self.assertEqual(outcome["steps"], startup.STEPS)
        child.terminate.assert_called_once()
        child.kill.assert_not_called()


if __name__ == "__main__":
    unittest.main()
