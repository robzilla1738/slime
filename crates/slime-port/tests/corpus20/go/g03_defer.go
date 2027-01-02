package main

import "fmt"

func traceOrder(x int64) int64 {
	defer fmt.Println("first", x)
	x = x + 10
	defer fmt.Println("second", x)
	defer func() {
		fmt.Println("closure")
	}()
	return x * 2
}

func main() {
	fmt.Println("ret", traceOrder(5))
}
