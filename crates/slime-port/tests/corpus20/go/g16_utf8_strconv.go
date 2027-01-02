package main

import (
	"fmt"
	"strconv"
)

func sumCsvInts(csv string) int64 {
	var total int64 = 0
	var cur int64 = 0
	var inNum bool = false
	for i := 0; i < len(csv); i++ {
		ch := csv[i]
		if ch >= '0' && ch <= '9' {
			cur = cur*10 + int64(ch-'0')
			inNum = true
		} else if inNum {
			total += cur
			cur = 0
			inNum = false
		}
	}
	if inNum {
		total += cur
	}
	return total
}

func main() {
	s := strconv.Itoa(int(sumCsvInts("12,34,56,78")))
	fmt.Println(s, len(s))
}
