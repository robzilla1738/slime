package main

import "fmt"

func fnv1a32(s string) uint32 {
	var h uint32 = 2166136261
	for i := 0; i < len(s); i++ {
		h = h ^ uint32(s[i])
		h = h * 16777619
	}
	return h
}

func adler32(s string) uint32 {
	var a uint32 = 1
	var b uint32 = 0
	for i := 0; i < len(s); i++ {
		a = (a + uint32(s[i])) % 65521
		b = (b + a) % 65521
	}
	return (b << 16) | a
}

func main() {
	fmt.Println(fnv1a32("slime-go"), adler32("slime-go"))
}
