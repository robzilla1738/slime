package sequence

import "testing"

func fibPair(n int) (a, b int) {
	b = 1
	for n > 0 {
		a, b = b, a+b
		n--
	}
	return
}

func GCD(x, y int) int {
	for y != 0 {
		x, y = y, x%y
	}
	return x
}

func sum(n int) int {
	a, b := 0, 1
	a, b = fibPair(n)
	_, c := fibPair(n + 1)
	return a + b + c
}

func TestSequences(t *testing.T) {
	a, b := fibPair(8)
	if a != 21 || b != 34 || sum(8) != 110 || GCD(98, 56) != 14 {
		t.Fatal("wrong sequence")
	}
}

func carry(x, y uint8) (uint8, uint8) {
	return x + y, x
}

func TestCarry(t *testing.T) {
	first, second := carry(240, 40)
	first, left := first+second, second
	if first != 8 || second != 240 || left != 240 {
		t.Fatal("expected wrapping arithmetic and old right-hand values")
	}
}
