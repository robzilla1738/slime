package main

import (
	"fmt"
	"strings"
)

func normalizeTag(s string) string {
	t := strings.TrimSpace(s)
	t = strings.TrimPrefix(t, "tag:")
	t = strings.TrimSuffix(t, "!")
	return strings.ToUpper(t)
}

func main() {
	tag := normalizeTag("  tag:hello-go!  ")
	parts := strings.Split("red,green,blue", ",")
	joined := strings.Join(parts, "-")
	fmt.Println(tag, strings.HasPrefix(tag, "HELLO"), strings.HasSuffix(tag, "GO"), strings.Contains(joined, "green"), strings.Index(joined, "blue"), joined)
}
