package web

import (
	"net/http"

	st "example.com/gocore/pkg/store"
)

type Router interface {
	Group(prefix string) Router
	POST(path string, fn func())
}

type Server struct {
	store    st.Store
	onDone   func()
	handlers map[string]func()
	chain    []func()
}

func NewServer(s st.Store) *Server {
	srv := &Server{
		store:  s,
		onDone: finish,
		handlers: map[string]func(){
			"health": healthCheck,
		},
		chain: []func(){stepOne},
	}
	return srv
}

func finish() {}
func healthCheck() {}
func stepOne() {}

func (s *Server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	s.GetItem(w, r)
}

func (s *Server) GetItem(w http.ResponseWriter, r *http.Request) {
	defer s.cleanup()
	go s.background()
	_ = s.store.Get("1")
	s.onDone()
	s.handlers["health"]()
	for _, h := range s.chain {
		h()
	}
	if m, ok := s.store.(*st.MemStore); ok {
		m.Flush()
	}
	switch x := s.store.(type) {
	case *st.SqlStore:
		x.Ping()
	}
}

func (s *Server) CreateItem() {
	s.store.Put("1", "v")
}

func (s *Server) background() {}
func (s *Server) cleanup() {}

func ExactMemOnly() {
	m, _ := st.NewMemStore()
	m.Get("exact")
}

func Register(mux *http.ServeMux, r Router, s *Server) {
	mux.HandleFunc("GET /api/items/{id}", s.GetItem)
	mux.Handle("/static/", s)
	v1 := r.Group("/api/v1")
	v1.POST("/items", s.CreateItem)
}

func DispatchHandler(h http.Handler, w http.ResponseWriter, r *http.Request) {
	h.ServeHTTP(w, r)
}

func wrap[T any](v T) T {
	return v
}

func secretInit() {}

func CallerA() {
	fn := wrap(secretInit)
	_ = fn
}

func CallerB() {
	val := wrap(0)
	_ = val
}

type WrongHandler struct{}
func (WrongHandler) ServeHTTP() {}

type Pair interface { Pair(a, b int) (x, y int) }
func DispatchPair(p Pair) { p.Pair(1, 2) }
type Fits struct{}
func (Fits) Pair(int, int) (int, int) { return 0, 0 }
type Variadic struct{}
func (Variadic) Pair(a int, b ...int) (int, int) { return 0, 0 }
type SingleResult struct{}
func (SingleResult) Pair(a, b int) int { return 0 }
