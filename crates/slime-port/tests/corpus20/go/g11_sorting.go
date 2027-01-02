package main

import "fmt"

func insertionSort(xs []int64) []int64 {
	out := make([]int64, len(xs))
	copy(out, xs)
	for i := 1; i < len(out); i++ {
		key := out[i]
		j := i - 1
		for j >= 0 && out[j] > key {
			out[j+1] = out[j]
			j--
		}
		out[j+1] = key
	}
	return out
}

func binarySearch(xs []int64, target int64) int64 {
	var lo int64 = 0
	var hi int64 = int64(len(xs)) - 1
	for lo <= hi {
		mid := lo + (hi-lo)/2
		if xs[mid] == target {
			return mid
		} else if xs[mid] < target {
			lo = mid + 1
		} else {
			hi = mid - 1
		}
	}
	return -1
}

func main() {
	sorted := insertionSort([]int64{42, 7, 19, 3, 25, 11})
	fmt.Println(sorted[0], sorted[5], binarySearch(sorted, 19), binarySearch(sorted, 100))
}
