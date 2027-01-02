package main

import "fmt"

func countHits(keys []string) map[string]int64 {
	counts := make(map[string]int64)
	for _, k := range keys {
		counts[k] = counts[k] + 1
	}
	return counts
}

func lookupOrDefault(m map[string]int64, k string, fallback int64) int64 {
	v, ok := m[k]
	if ok {
		return v
	}
	return fallback
}

func main() {
	m := countHits([]string{"a", "b", "a", "c", "a", "b"})
	fmt.Println(lookupOrDefault(m, "a", -1), lookupOrDefault(m, "z", 99), len(m))
	delete(m, "b")
	fmt.Println(lookupOrDefault(m, "b", -5), len(m))
	var sum int64 = 0
	for _, v := range m {
		sum += v
	}
	clear(m)
	fmt.Println(sum, len(m))
}
