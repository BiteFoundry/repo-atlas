package store

import "testing"

func TestStore(t *testing.T) {
	m, _ := NewMemStore()
	m.Get("a")
}
