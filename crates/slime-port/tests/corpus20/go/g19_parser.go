package main

import "fmt"

func evalSimple(expr string) int64 {
	var acc int64 = 0
	var cur int64 = 0
	var op byte = '+'
	for i := 0; i <= len(expr); i++ {
		var ch byte = '+'
		if i < len(expr) {
			ch = expr[i]
		}
		if ch >= '0' && ch <= '9' {
			cur = cur*10 + int64(ch-'0')
		} else if ch == '+' || ch == '-' || i == len(expr) {
			if op == '+' {
				acc += cur
			} else {
				acc -= cur
			}
			cur = 0
			op = ch
		}
	}
	return acc
}

func main() {
	fmt.Println(evalSimple("12+30-7+15-8"), evalSimple("100-25-25"))
}
