package main

import "fmt"

func popcount(x uint64) int64 {
	var count int64 = 0
	for x != 0 {
		x = x & (x - 1)
		count++
	}
	return count
}

func bitClear(flags uint64, mask uint64) uint64 {
	flags &^= mask
	return flags &^ 1
}

func rotl32(x uint32, k uint32) uint32 {
	return (x << k) | (x >> (32 - k))
}

func main() {
	fmt.Println(popcount(0xF055AA), bitClear(0xFF, 0x0C), rotl32(0x12345678, 8))
}
