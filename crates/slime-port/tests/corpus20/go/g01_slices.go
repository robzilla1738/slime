package main

import "fmt"

func sumSlice(xs []int64) int64 {
	var total int64 = 0
	for _, x := range xs {
		total += x
	}
	return total
}

func reverseCopy(src []int64) []int64 {
	dst := make([]int64, len(src))
	copy(dst, src)
	i := 0
	j := len(dst) - 1
	for i < j {
		dst[i], dst[j] = dst[j], dst[i]
		i++
		j--
	}
	return dst
}

func main() {
	xs := []int64{10, 20, 30}
	xs = append(xs, 40, 50)
	extra := []int64{60, 70}
	xs = append(xs, extra...)
	mid := xs[2:5]
	rev := reverseCopy(mid)
	fmt.Println(len(xs), sumSlice(xs), sumSlice(mid), rev[0], rev[2])
}
