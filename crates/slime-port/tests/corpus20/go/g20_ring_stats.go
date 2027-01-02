package main

import "fmt"

type Counter struct {
	Total int64
	Count int64
	Min   int64
	Max   int64
}

func (c *Counter) Add(v int64) {
	if c.Count == 0 {
		c.Min = v
		c.Max = v
	} else {
		if v < c.Min {
			c.Min = v
		}
		if v > c.Max {
			c.Max = v
		}
	}
	c.Total += v
	c.Count++
}

func main() {
	c := Counter{}
	for _, v := range []int64{14, 3, 29, 8, 17, 11} {
		c.Add(v)
	}
	fmt.Println(c.Count, c.Total, c.Min, c.Max)
}
