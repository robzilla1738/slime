"""Verify H3Client.open_with_deadline and H3Server.receive_with_deadline across VM, JIT, and native."""
from loopback import check_pair

if __name__ == "__main__":
    check_pair("vm", "jit", "deadline_")
    check_pair("jit", "vm", "deadline_")
    check_pair("native", "vm", "deadline_")
    check_pair("jit", "native", "deadline_")
    check_pair("native", "native", "deadline_")
