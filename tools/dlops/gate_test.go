package main

import (
	"bytes"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

// Runs the gate in a throwaway repo with a stub replay command (ported from pda-sync-gate.test.sh).
func TestGate(t *testing.T) {
	dir := t.TempDir()
	git := func(a ...string) {
		c := exec.Command("git", append([]string{"-c", "user.email=t@t", "-c", "user.name=t"}, a...)...)
		c.Dir = dir
		if out, err := c.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %s", a, out)
		}
	}
	git("init", "-q", ".")
	git("commit", "-q", "--allow-empty", "-m", "base")
	git("branch", "base")
	t.Setenv("DLOPS_ROOT", dir)
	t.Setenv("HOME", dir)
	expect := func(name string, want int, text, stub string) {
		t.Setenv("PDA_GATE_LIVE_CMD", stub)
		got := 0
		out := captureStdout(t, func() {
			if err := cmdGate([]string{"base"}); err != nil {
				if ec, ok := err.(exitCode); ok {
					got = int(ec)
				} else {
					t.Fatalf("%s: %v", name, err)
				}
			}
		})
		if got != want || !bytes.Contains([]byte(out), []byte(text)) {
			t.Errorf("%s: exit %d: %s", name, got, out)
		}
	}
	expect("no change skips", 0, "did not run", "exit 9")
	p := filepath.Join(dir, "crates/dl-agent-pda-sync/src/commands")
	os.MkdirAll(p, 0o755)
	os.WriteFile(filepath.Join(p, "a.rs"), []byte("x"), 0o644)
	expect("replay runs and passes", 0, "replay-ran", "echo replay-ran")
	expect("replay failure fails the gate", 7, "replay-ran", "echo replay-ran; exit 7")
}

// captureStdout runs f with os.Stdout redirected to a pipe; the child process inherits it.
func captureStdout(t *testing.T, f func()) string {
	t.Helper()
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	old := os.Stdout
	os.Stdout = w
	done := make(chan string)
	go func() {
		var b bytes.Buffer
		b.ReadFrom(r)
		done <- b.String()
	}()
	f()
	os.Stdout = old
	w.Close()
	return <-done
}
