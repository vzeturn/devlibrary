package rtclient

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
)

func mcp(text string) string {
	b, _ := json.Marshal(map[string]any{"result": map[string]any{"content": []map[string]string{{"text": text}}}})
	return string(b)
}

// fake serves queued replies in order and records request bodies; it is a local server, never the live hub.
func fake(t *testing.T, replies ...func(w http.ResponseWriter)) (*Client, *[]string, *[]string) {
	t.Helper()
	var mu sync.Mutex
	var bodies, auth []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		b, _ := io.ReadAll(r.Body)
		mu.Lock()
		i := len(bodies)
		bodies = append(bodies, string(b))
		auth = append(auth, r.Header.Get("Authorization"))
		mu.Unlock()
		replies[i](w)
	}))
	t.Cleanup(srv.Close)
	return FromToken(srv.URL, "tok"), &bodies, &auth
}

func ok(body string) func(http.ResponseWriter) {
	return func(w http.ResponseWriter) { _, _ = w.Write([]byte(body)) }
}

func TestRequestsAndAuth(t *testing.T) {
	c, bodies, auth := fake(t, ok(mcp(`{"result":{"items":[{"id":7,"code":"RT-7","status":"approved"}]}}`)))
	rs, err := c.Requests(context.Background(), "approved")
	if err != nil || len(rs) != 1 || rs[0].Code != "RT-7" || rs[0].ID.String() != "7" {
		t.Fatal(rs, err)
	}
	if (*auth)[0] != "Bearer tok" || !strings.Contains((*bodies)[0], "rt.list_requests") {
		t.Fatal(*auth, *bodies)
	}
}

func TestPagedAndSSE(t *testing.T) {
	p1 := mcp(`{"part":"{\"result\":[{\"id\":\"a\",","next_cursor":"c1"}`)
	p2 := mcp(`{"part":"\"name\":\"N\"}]}","next_cursor":""}`)
	c, bodies, _ := fake(t, ok(p1), ok(p2))
	ps, err := c.Projects(context.Background())
	if err != nil || len(ps) != 1 || ps[0].Name != "N" || !strings.Contains((*bodies)[1], "c1") {
		t.Fatal(ps, err)
	}
	c2, _, _ := fake(t, ok("event: message\ndata: "+mcp("{\"result\":[]}")+"\n\n"))
	if ps, err := c2.Projects(context.Background()); err != nil || len(ps) != 0 {
		t.Fatal(ps, err)
	}
}

func TestErrorsAndConfirm(t *testing.T) {
	c, bodies, _ := fake(t,
		func(w http.ResponseWriter) { w.WriteHeader(503) },
		ok(`{"error":{"message":"nope"}}`),
		ok(`{"result":{"isError":true,"content":[{"text":"boom"}]}}`),
		ok(mcp("null")))
	ctx := context.Background()
	if _, err := c.Projects(ctx); err == nil || !strings.Contains(err.Error(), "503") {
		t.Fatal(err)
	}
	if _, err := c.Projects(ctx); err == nil || !strings.Contains(err.Error(), "nope") {
		t.Fatal(err)
	}
	if _, err := c.Projects(ctx); err == nil || !strings.Contains(err.Error(), "boom") {
		t.Fatal(err)
	}
	if err := c.Confirm(ctx, "RT-1", "ok", &TestRun{Command: "go test", Passed: 2}); err != nil || !strings.Contains((*bodies)[3], "confirm_delivery") {
		t.Fatal(err)
	}
}

func TestFromClaudeJSON(t *testing.T) {
	f := filepath.Join(t.TempDir(), "c.json")
	_ = os.WriteFile(f, []byte(`{"mcpServers":{"rt":{"url":"http://x/mcp","headers":{"Authorization":"Bearer z"}}}}`), 0o600)
	c, err := FromClaudeJSON(f)
	if err != nil || c.URL != "http://x/mcp" || c.Headers["Authorization"] != "Bearer z" || strings.Contains(c.String(), "Bearer") {
		t.Fatal(c, err)
	}
	_ = os.WriteFile(f, []byte("{}"), 0o600)
	if _, err := FromClaudeJSON(f); err == nil {
		t.Fatal("want error")
	}
}

func TestSprintsAndRequestFields(t *testing.T) {
	c, bodies, _ := fake(t,
		ok(mcp("{\"sprints\":[{\"id\":7,\"title\":\"S1\",\"project_id\":\"p\",\"status\":\"active\",\"done\":2,\"total\":5}]}")),
		ok(mcp("[{\"id\":8,\"name\":\"S2\"}]")),
		ok(mcp("{\"code\":\"RT-1\",\"description\":\"d\",\"kind\":\"bug\",\"created_at\":\"2026-01-01\",\"sprint_id\":7}")),
	)
	ss, err := c.Sprints(context.Background(), "p")
	if err != nil || len(ss) != 1 || ss[0].Title != "S1" || ss[0].Done != 2 || ss[0].Total != 5 {
		t.Fatal(ss, err)
	}
	if !strings.Contains((*bodies)[0], "list_sprints({project_id:") {
		t.Fatal((*bodies)[0])
	}
	if ss, err = c.Sprints(context.Background(), ""); err != nil || len(ss) != 1 || ss[0].ID.String() != "8" {
		t.Fatal(ss, err)
	}
	r, err := c.Get(context.Background(), "RT-1")
	if err != nil || r.Description != "d" || r.Kind != "bug" || r.CreatedAt != "2026-01-01" || r.SprintID.String() != "7" {
		t.Fatal(r, err)
	}
}
