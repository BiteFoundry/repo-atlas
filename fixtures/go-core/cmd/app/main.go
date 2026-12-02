package main

import (
	"example.com/gocore/pkg/store"
	"example.com/gocore/pkg/web"
)

type Command struct {
	Use string
	Run func()
}

var rootCmd = &Command{
	Use: "serve --port 8080",
	Run: runServe,
}

func init() {
	boot()
}

func boot() {}

func transform(x int) int {
	return x + 1
}

func runServe() {
	m, _ := store.NewMemStore()
	srv := web.NewServer(m)
	srv.CreateItem()
}

func main() {
	_ = store.Map[int, int]([]int{1, 2}, transform)
	runServe()
}
