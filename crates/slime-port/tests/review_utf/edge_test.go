package edge

import "testing"

func TestBoundaries(t *testing.T) {
    if Tail("😀é") != 2 { t.Fatal("four-byte scalar") }
    if Tail("�") != -3 { t.Fatal("explicit replacement") }
    if Tail("") != 0 { t.Fatal("empty") }
    if Tail("a🦀") != 4 { t.Fatal("ASCII first") }
}
