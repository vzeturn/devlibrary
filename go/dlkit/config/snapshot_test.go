package config

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

type snap struct {
	ListenAddr string `json:"listenAddr"`
	Limits     struct {
		MaxConns int `json:"maxConns"`
	} `json:"limits"`
}

func TestParseSnapshotTypedAndCamelCase(t *testing.T) {
	s, err := ParseSnapshot[snap]([]byte(`{"listenAddr":":1","limits":{"maxConns":5}}`))
	if err != nil || s.ListenAddr != ":1" || s.Limits.MaxConns != 5 {
		t.Fatal(s, err)
	}
	for _, bad := range []string{`{"listen_addr":"x"}`, `{"ListenAddr":"x"}`, `{"limits":{"max-conns":1}}`} {
		if _, err := ParseSnapshot[snap]([]byte(bad)); err == nil || !strings.Contains(err.Error(), "camelCase") {
			t.Fatal(bad, err)
		}
	}
	if _, err := ParseSnapshot[snap]([]byte(`{"other":1}`)); err == nil {
		t.Fatal("unknown field accepted")
	}
}

func TestWatcherKeepsLastGood(t *testing.T) {
	p := filepath.Join(t.TempDir(), "c.json")
	write := func(s string) {
		if err := os.WriteFile(p, []byte(s), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	write(`{"listenAddr":"a"}`)
	changes := make(chan string, 4)
	w, err := NewWatcher[snap](p, WithInterval[snap](5*time.Millisecond), OnChange(func(s *snap) { changes <- s.ListenAddr }))
	if err != nil || w.Current().ListenAddr != "a" {
		t.Fatal(err)
	}
	if v := <-changes; v != "a" {
		t.Fatal(v)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go w.Run(ctx)

	write(`{"listenAddr":`)
	deadline := time.Now().Add(2 * time.Second)
	for w.Err() == nil && time.Now().Before(deadline) {
		time.Sleep(5 * time.Millisecond)
	}
	if w.Err() == nil || w.Current().ListenAddr != "a" {
		t.Fatal("bad file must keep last good", w.Err())
	}
	write(`{"listenAddr":"b"}`)
	select {
	case v := <-changes:
		if v != "b" {
			t.Fatal(v)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("no reload")
	}
	if w.Current().ListenAddr != "b" || w.Err() != nil {
		t.Fatal("good file clears the error")
	}
}

func TestNewWatcherFirstLoadMustSucceed(t *testing.T) {
	if _, err := NewWatcher[snap](filepath.Join(t.TempDir(), "missing.json")); err == nil {
		t.Fatal("want error")
	}
}
