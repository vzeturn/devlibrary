package config

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"regexp"
	"sync"
	"sync/atomic"
	"time"
)

var camelKey = regexp.MustCompile(`^[a-z][a-zA-Z0-9]*$`)

// ParseSnapshot decodes a JSON object into T. Every object key at any depth must be camelCase
// (lower first letter, letters and digits only); unknown fields of T are errors.
func ParseSnapshot[T any](raw []byte) (*T, error) {
	var generic any
	if err := json.Unmarshal(raw, &generic); err != nil {
		return nil, fmt.Errorf("config: not valid JSON: %w", err)
	}
	if _, ok := generic.(map[string]any); !ok {
		return nil, errors.New("config: top level must be a JSON object")
	}
	if err := checkKeys("", generic); err != nil {
		return nil, err
	}
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	var out T
	if err := dec.Decode(&out); err != nil {
		return nil, fmt.Errorf("config: %w", err)
	}
	return &out, nil
}

func checkKeys(path string, v any) error {
	switch t := v.(type) {
	case map[string]any:
		for k, x := range t {
			p := k
			if path != "" {
				p = path + "." + k
			}
			if !camelKey.MatchString(k) {
				return fmt.Errorf("config: key %q is not camelCase", p)
			}
			if err := checkKeys(p, x); err != nil {
				return err
			}
		}
	case []any:
		for _, x := range t {
			if err := checkKeys(path, x); err != nil {
				return err
			}
		}
	}
	return nil
}

// Load reads a JSON file into a typed snapshot (see ParseSnapshot).
func Load[T any](path string) (*T, error) {
	raw, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	s, err := ParseSnapshot[T](raw)
	if err != nil {
		return nil, fmt.Errorf("%s: %w", path, err)
	}
	return s, nil
}

// Watcher holds the current typed snapshot of a config file and reloads it when the file changes.
// A file that fails to parse never replaces the last good snapshot; the error is kept in Err.
type Watcher[T any] struct {
	path     string
	interval time.Duration
	onChange func(*T)
	onError  func(error)

	cur atomic.Pointer[T]
	mu  sync.Mutex
	err error
	sig []byte
}

// WatcherOption tunes a Watcher.
type WatcherOption[T any] func(*Watcher[T])

// WithInterval sets the poll interval (default 2s).
func WithInterval[T any](d time.Duration) WatcherOption[T] {
	return func(w *Watcher[T]) { w.interval = d }
}

// OnChange is called with each new good snapshot after a reload.
func OnChange[T any](f func(*T)) WatcherOption[T] { return func(w *Watcher[T]) { w.onChange = f } }

// OnError is called with each reload failure (the last good snapshot stays).
func OnError[T any](f func(error)) WatcherOption[T] { return func(w *Watcher[T]) { w.onError = f } }

// NewWatcher loads path once; the first load must succeed.
func NewWatcher[T any](path string, opts ...WatcherOption[T]) (*Watcher[T], error) {
	w := &Watcher[T]{path: path, interval: 2 * time.Second}
	for _, o := range opts {
		o(w)
	}
	if _, err := w.Reload(); err != nil {
		return nil, err
	}
	return w, nil
}

// Current is the last good snapshot; never nil after NewWatcher.
func (w *Watcher[T]) Current() *T { return w.cur.Load() }

// Err is the error of the latest reload attempt, nil when it succeeded.
func (w *Watcher[T]) Err() error {
	w.mu.Lock()
	defer w.mu.Unlock()
	return w.err
}

// Reload re-reads the file now. It reports whether a new snapshot was installed; on error the previous one stays.
func (w *Watcher[T]) Reload() (bool, error) {
	raw, err := os.ReadFile(w.path)
	if err == nil {
		w.mu.Lock()
		same := w.sig != nil && bytes.Equal(w.sig, raw)
		w.mu.Unlock()
		if same {
			return false, nil
		}
		var s *T
		if s, err = ParseSnapshot[T](raw); err == nil {
			w.mu.Lock()
			w.sig, w.err = raw, nil
			w.mu.Unlock()
			w.cur.Store(s)
			if w.onChange != nil {
				w.onChange(s)
			}
			return true, nil
		}
		err = fmt.Errorf("%s: %w", w.path, err)
	}
	w.mu.Lock()
	w.err = err
	w.mu.Unlock()
	if w.onError != nil {
		w.onError(err)
	}
	return false, err
}

// Run polls until ctx ends.
func (w *Watcher[T]) Run(ctx context.Context) {
	t := time.NewTicker(w.interval)
	defer t.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
			_, _ = w.Reload()
		}
	}
}
