// Package log builds the slog logger the Go tools share (twin of Rust dl-log's levels and redaction).
package log

import (
	"bytes"
	"context"
	"io"
	"log/slog"
	"strings"
	"sync"
	"time"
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

// StdTimestamp is the Go log package timestamp layout.
const StdTimestamp = "2006/01/02 15:04:05"

// NewStd is New with the Go log package look: text lines start with "2006/01/02 15:04:05 " (local time)
// and carry no time= attribute; JSON output keeps a time field formatted the same way.
func NewStd(w io.Writer, level string, jsonOut bool) *slog.Logger {
	lvl := ParseLevel(level)
	if jsonOut {
		return slog.New(slog.NewJSONHandler(w, &slog.HandlerOptions{Level: lvl, ReplaceAttr: func(g []string, a slog.Attr) slog.Attr {
			if len(g) == 0 && a.Key == slog.TimeKey && a.Value.Kind() == slog.KindTime {
				return slog.String(slog.TimeKey, a.Value.Time().Local().Format(StdTimestamp))
			}
			return scrub(g, a)
		}}))
	}
	sink := &sinkBuf{w: w}
	inner := slog.NewTextHandler(&sink.buf, &slog.HandlerOptions{Level: lvl, ReplaceAttr: func(g []string, a slog.Attr) slog.Attr {
		if len(g) == 0 && a.Key == slog.TimeKey {
			return slog.Attr{}
		}
		return scrub(g, a)
	}})
	return slog.New(&prefixHandler{h: inner, sink: sink})
}

// sinkBuf lets the inner handler render into a buffer that is written out as one line with the prefix.
type sinkBuf struct {
	mu  sync.Mutex
	buf bytes.Buffer
	w   io.Writer
}

type prefixHandler struct {
	h    slog.Handler
	sink *sinkBuf
}

func (p *prefixHandler) Enabled(ctx context.Context, l slog.Level) bool { return p.h.Enabled(ctx, l) }

func (p *prefixHandler) Handle(ctx context.Context, r slog.Record) error {
	p.sink.mu.Lock()
	defer p.sink.mu.Unlock()
	p.sink.buf.Reset()
	if err := p.h.Handle(ctx, r); err != nil {
		return err
	}
	ts := r.Time
	if ts.IsZero() {
		ts = time.Now()
	}
	line := append([]byte(ts.Local().Format(StdTimestamp)+" "), p.sink.buf.Bytes()...)
	_, err := p.sink.w.Write(line)
	return err
}

func (p *prefixHandler) WithAttrs(as []slog.Attr) slog.Handler {
	return &prefixHandler{h: p.h.WithAttrs(as), sink: p.sink}
}

func (p *prefixHandler) WithGroup(n string) slog.Handler {
	return &prefixHandler{h: p.h.WithGroup(n), sink: p.sink}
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
