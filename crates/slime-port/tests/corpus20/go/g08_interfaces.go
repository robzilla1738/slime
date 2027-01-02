package main

import "fmt"

type Measurable interface {
	Area() int64
	Perimeter() int64
}

type Rect struct {
	W int64
	H int64
}

func (r Rect) Area() int64 {
	return r.W * r.H
}

func (r Rect) Perimeter() int64 {
	return 2 * (r.W + r.H)
}

type Square struct {
	Side int64
}

func (s Square) Area() int64 {
	return s.Side * s.Side
}

func (s Square) Perimeter() int64 {
	return 4 * s.Side
}

func totalScore(m Measurable) int64 {
	return m.Area() + m.Perimeter()
}

func main() {
	r := Rect{W: 4, H: 6}
	s := Square{Side: 5}
	fmt.Println(totalScore(r), totalScore(s), r.Area(), s.Perimeter())
}
