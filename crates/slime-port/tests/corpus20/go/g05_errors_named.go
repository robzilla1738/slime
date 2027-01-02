package main

import (
	"errors"
	"fmt"
	"strconv"
)

func parsePositive(s string) (val int64, err error) {
	n, e := strconv.Atoi(s)
	if e != nil {
		return 0, e
	}
	if n <= 0 {
		return 0, errors.New("non-positive")
	}
	val = int64(n)
	return
}

func doublePositive(s string) (int64, error) {
	n, err := parsePositive(s)
	if err != nil {
		return 0, err
	}
	return n * 2, nil
}

func main() {
	a, ea := doublePositive("21")
	b, eb := doublePositive("-3")
	c, ec := doublePositive("bad")
	fmt.Println(a, ea == nil, b, eb != nil, c, ec != nil)
}
