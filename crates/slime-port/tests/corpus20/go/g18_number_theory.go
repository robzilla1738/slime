package main

import "fmt"

func gcd(a int64, b int64) int64 {
	for b != 0 {
		a, b = b, a%b
	}
	return a
}

func isPrime(n int64) bool {
	if n < 2 {
		return false
	}
	for d := int64(2); d*d <= n; d++ {
		if n%d == 0 {
			return false
		}
	}
	return true
}

func countPrimes(limit int64) int64 {
	var c int64 = 0
	for n := int64(2); n <= limit; n++ {
		if isPrime(n) {
			c++
		}
	}
	return c
}

func main() {
	fmt.Println(gcd(1071, 462), countPrimes(50))
}
