//go:build !windows

package main

import "fmt"

func startCapture() {
	fmt.Println("Global keyboard/mouse capture is only available on Windows. Use -simulate to feed test input on stdin.")
}
func waitExit() {}
