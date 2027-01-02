package edge

import "unicode/utf8"

func Tail(s string) int {
    r, n := utf8.DecodeRuneInString(s)
    if r == utf8.RuneError {
        return -n
    }
    return len(s[n:])
}
