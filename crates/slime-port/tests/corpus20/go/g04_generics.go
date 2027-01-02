package main

import "fmt"

func identity[T any](v T) T {
	return v
}

func pickFirst[T any](a T, b T, useA bool) T {
	if useA {
		return a
	}
	return b
}

type Box[T any] struct {
	Value T
}

func main() {
	b := Box[int64]{Value: 42}
	fmt.Println(identity(b.Value), pickFirst(int64(7), int64(9), true), pickFirst("hi", "bye", false))
}
