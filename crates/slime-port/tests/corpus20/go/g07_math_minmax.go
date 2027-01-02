package main

import (
	"fmt"
	"math"
)

func main() {
	a := math.Sqrt(81.0)
	b := math.Pow(2.0, 5.0)
	c := math.Abs(-7.5)
	d := math.Floor(3.9)
	e := math.Ceil(3.1)
	f := math.Round(3.6)
	g := math.Hypot(3.0, 4.0)
	h := math.Min(10.0, 4.0)
	k := math.Max(10.0, 4.0)
	fmt.Println(int64(a), int64(b), int64(c*2.0), int64(d), int64(e), int64(f), int64(g), int64(h), int64(k), min(int64(9), int64(3)), max(int64(9), int64(3)))
}
