package main

import "fmt"

func applyTwice(x int64, fn func(int64) int64) int64 {
	return fn(fn(x))
}

func main() {
	step := func(v int64) int64 {
		return v*2 + 1
	}
	var acc int64 = 0
	for i := range 6 {
		acc += int64(i)
	}
	iife := func(a int64, b int64) int64 {
		return a*a + b*b
	}(3, 4)
	fmt.Println(applyTwice(3, step), acc, iife)
}
