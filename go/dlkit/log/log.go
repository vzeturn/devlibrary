// Package log builds the slog logger the Go tools share (twin of Rust dl-log's levels and redaction).
package log

import (
	"io"
	"log/slog"
	"strings"
)

// Redacted replaces a secret value.
const Redacted = "[redacted]"

var secretKeys = []string{"token", "secret", "password", "authorization", "api_key", "apikey"}

// ParseLevel reads trace/debug/info/warn/error/fatal (case-insensitive); unknown text is info.
func ParseLevel(s string) slog.Level {
	switch strings.ToLower(strings.TrimSpace(s)) {
	case "trace", "debug", "verbose":
		return slog.LevelDebug
	case "warn", "warning":
		return slog.LevelWarn
	case "error", "fatal":
		return slog.LevelError
	}
	return slog.LevelInfo
}

// New returns a logger writing JSON (or text when jsonOut is false) to w, scrubbing secret-named attributes.
func New(w io.Writer, level string, jsonOut bool) *slog.Logger {
	opts := &slog.HandlerOptions{Level: ParseLevel(level), ReplaceAttr: scrub}
	if jsonOut {
		return slog.New(slog.NewJSONHandler(w, opts))
	}
	return slog.New(slog.NewTextHandler(w, opts))
}

func scrub(_ []string, a slog.Attr) slog.Attr {
	k := strings.ToLower(a.Key)
	for _, s := range secretKeys {
		if strings.Contains(k, s) {
			return slog.String(a.Key, Redacted)
		}
	}
	return a
}
