package log

import (
	"bytes"
	"log/slog"
	"regexp"
	"strings"
	"testing"
)

func TestScrubAndLevel(t *testing.T) {
	var b bytes.Buffer
	l := New(&b, "warn", true)
	l.Info("hidden")
	l.Warn("shown", "rt_token", "SECRETVALUE", "n", 1)
	out := b.String()
	if strings.Contains(out, "hidden") || strings.Contains(out, "SECRETVALUE") || !strings.Contains(out, Redacted) || !strings.Contains(out, "shown") {
		t.Fatal(out)
	}
	if ParseLevel("Verbose") != slog.LevelDebug || ParseLevel("nonsense") != slog.LevelInfo {
		t.Fatal("levels")
	}
}

func TestNewStdPrefix(t *testing.T) {
	var b bytes.Buffer
	l := NewStd(&b, "info", false).With("a", 1)
	l.Warn("shown", "rt_token", "SECRETVALUE")
	if !regexp.MustCompile("^\\d{4}/\\d{2}/\\d{2} \\d{2}:\\d{2}:\\d{2} level=WARN msg=shown a=1 rt_token=\\[redacted\\]\\n$").MatchString(b.String()) {
		t.Fatalf("%q", b.String())
	}
	b.Reset()
	NewStd(&b, "info", true).Info("x")
	if !regexp.MustCompile("\"time\":\"\\d{4}/\\d{2}/\\d{2} \\d{2}:\\d{2}:\\d{2}\"").MatchString(b.String()) {
		t.Fatal(b.String())
	}
}

func TestNewStdAttrsAndGroup(t *testing.T) {
	var b bytes.Buffer
	l := NewStd(&b, "info", false).WithGroup("g").With("a", 1)
	l.Info("m", "api_key", "SECRET", "n", 2)
	out := b.String()
	if !strings.Contains(out, "msg=m g.a=1 g.api_key=[redacted] g.n=2\n") || strings.Contains(out, "SECRET") || strings.Count(out, "\n") != 1 {
		t.Fatalf("%q", out)
	}
	if !regexp.MustCompile("^\\d{4}/\\d{2}/\\d{2} \\d{2}:\\d{2}:\\d{2} level=INFO ").MatchString(out) {
		t.Fatalf("%q", out)
	}
}
