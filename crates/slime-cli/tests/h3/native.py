"""Native code must implement the same API in both directions."""
from loopback import check_pair

check_pair("native", "vm", "typed_")
check_pair("jit", "native", "typed_")
check_pair("native", "native")
