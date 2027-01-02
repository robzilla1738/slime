package main

import "fmt"

func sumAll(base int64, nums ...int64) int64 {
	total := base
	for _, n := range nums {
		total += n
	}
	return total
}

func main() {
	s1 := sumAll(10, 1, 2, 3, 4)
	xs := []int64{5, 6, 7}
	s2 := sumAll(0, xs...)
	s3 := sumAll(100)
	fmt.Println(s1, s2, s3)
}
