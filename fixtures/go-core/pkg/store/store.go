package store

// Store defines persistent key-value operations.
type Store interface {
	Get(id string) string
	Put(id string, val string)
}

type Logger struct{}

// Log writes an audit entry.
func (l *Logger) Log(msg string) {}

type BaseStore struct {
	*Logger
}

func (b *BaseStore) Put(id string, val string) {
	b.Log(id)
}

type MemStore struct {
	BaseStore
}

// NewMemStore creates an in-memory store.
func NewMemStore() (*MemStore, error) {
	return &MemStore{BaseStore: BaseStore{Logger: &Logger{}}}, nil
}

func (m *MemStore) Get(id string) string {
	m.Log(id)
	return id
}

func (m *MemStore) Flush() {}

type SqlStore struct{}

func (s *SqlStore) Get(id string) string { return id }
func (s *SqlStore) Put(id string, val string) {}
func (s *SqlStore) Ping() {}

type Box[T any] struct {
	Value T
}

func (b *Box[T]) Unwrap() T {
	return b.Value
}

// Map applies fn to each element.
func Map[T any, U any](xs []T, fn func(T) U) []U {
	out := make([]U, 0)
	for _, x := range xs {
		out = append(out, fn(x))
	}
	return out
}
