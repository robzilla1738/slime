package main

import "fmt"

func divMod(a int64, b int64) (int64, int64) {
	return a / b, a % b
}

func fib(n int64) int64 {
	var a int64 = 0
	var b int64 = 1
	for range n {
		a, b = b, a+b
	}
	return a
}

func main() {
	q, r := divMod(47, 6)
	fmt.Println(q, r, fib(12))
}
