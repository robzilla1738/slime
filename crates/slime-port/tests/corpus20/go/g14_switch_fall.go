package main

import "fmt"

func classifyGrade(score int64) string {
	switch {
	case score >= 90:
		return "A"
	case score >= 80:
		return "B"
	case score >= 70:
		return "C"
	default:
		return "F"
	}
}

func cascade(n int64) int64 {
	var acc int64 = 0
	switch n {
	case 1:
		acc += 10
		fallthrough
	case 2:
		acc += 20
		fallthrough
	case 3:
		acc += 30
	default:
		acc = 99
	}
	return acc
}

func main() {
	fmt.Println(classifyGrade(92), classifyGrade(75), cascade(1), cascade(2), cascade(9))
}
