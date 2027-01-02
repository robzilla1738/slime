package main

import "fmt"

type State int64

const (
	StateIdle State = iota
	StateRun
	StateWait
	StateDone
)

func step(s State) State {
	switch s {
	case StateIdle:
		return StateRun
	case StateRun:
		return StateWait
	case StateWait:
		return StateDone
	default:
		return StateIdle
	}
}

func main() {
	s := StateIdle
	s = step(s)
	s = step(s)
	s = step(s)
	fmt.Println(int64(s), int64(step(s)))
}
