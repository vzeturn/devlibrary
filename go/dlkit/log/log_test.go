package log

import (
	"bytes"
	"log/slog"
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
