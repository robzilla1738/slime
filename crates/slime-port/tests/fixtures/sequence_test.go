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

func Spin(n int32) (out int32) {
	var a, b, c int32 = 3, 5, 7
	for n > 0 {
		a, b, c = c, a+b, b
		n--
	}
	out = 100*a + 10*b + c
	return
}

func group(n int32) int32 {
	var (
		zero, other int32
		x, y        = carry(250, 18)
		_, z        = carry(5, 0)
	)
	if zero != 0 || other != 0 || x != 12 || y != 250 || z != 5 {
		return -1
	}
	{
		var n, prev int32 = 7, n
		return 100*n + prev
	}
}

func TestGrouped(t *testing.T) {
	if Spin(0) != 357 || Spin(1) != 785 || group(12) != 712 {
		t.Fatal("incorrect grouped var declaration")
	}
}
