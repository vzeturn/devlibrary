// Package rtclient is the Go client of the Request Tracking hub (twin of Rust dl-rt-client).
// All calls go through the hub's MCP code-mode "run" tool.
package rtclient

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"strings"
	"time"
)

// Client calls the hub.
type Client struct {
	URL     string
	Headers map[string]string
	HTTP    *http.Client
}

// FromClaudeJSON reads mcpServers.rt (url, headers) of a Claude Code config file.
func FromClaudeJSON(path string) (*Client, error) {
	raw, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	var cfg struct {
		Servers map[string]struct {
			URL     string            `json:"url"`
			Headers map[string]string `json:"headers"`
		} `json:"mcpServers"`
	}
	if err := json.Unmarshal(raw, &cfg); err != nil {
		return nil, fmt.Errorf("%s: %w", path, err)
	}
	s, ok := cfg.Servers["rt"]
	if !ok || s.URL == "" {
		return nil, errors.New(path + ": no mcpServers.rt")
	}
	return &Client{URL: s.URL, Headers: s.Headers, HTTP: &http.Client{Timeout: 25 * time.Second}}, nil
}

// FromToken builds a client from a URL and a Bearer token (dl-config keys rt.url, rt.token).
func FromToken(url, token string) *Client {
	h := map[string]string{}
	if token != "" {
		h["Authorization"] = "Bearer " + token
	}
	return &Client{URL: url, Headers: h, HTTP: &http.Client{Timeout: 25 * time.Second}}
}

// String hides header values.
func (c *Client) String() string { return "rtclient(" + c.URL + ")" }

// Project is a project with its repository path.
type Project struct {
	ID       string `json:"id"`
	Name     string `json:"name"`
	RepoPath string `json:"repo_path"`
}

// TestRun is the automated result recorded with a delivery.
type TestRun struct {
	Command string `json:"command"`
	Passed  int    `json:"passed"`
	Failed  int    `json:"failed"`
}

// Request is the part of a request the dispatchers read.
type Request struct {
	ID           json.Number `json:"id"`
	Code         string      `json:"code"`
	ProjectID    string      `json:"project_id"`
	Title        string      `json:"title"`
	Status       string      `json:"status"`
	Priority     string      `json:"priority"`
	WaitingOn    string      `json:"waiting_on"`
	UpdatedAt    string      `json:"updated_at"`
	SelfChecked  bool        `json:"self_checked"`
	Description  string      `json:"description"`
	Kind         string      `json:"kind"`
	CreatedAt    string      `json:"created_at"`
	WaitingUntil string      `json:"waiting_until"`
	SprintID     json.Number `json:"sprint_id"`
	Tests        *TestRun    `json:"tests"`
	TestReport   *TestRun    `json:"test_report"`
}

// Run is the recorded test run, wherever the hub put it.
func (r Request) Run() *TestRun {
	if r.Tests != nil {
		return r.Tests
	}
	return r.TestReport
}

// Sprint is one sprint of list_sprints (progress counters as the hub reports them; live reply 2026-12-19: {sprints:[{id,title,project_id,status,goal,start_date,end_date,done,total,...}]}).
type Sprint struct {
	ID        json.Number `json:"id"`
	Title     string      `json:"title"`
	ProjectID string      `json:"project_id"`
	Status    string      `json:"status"`
	Goal      string      `json:"goal"`
	StartDate string      `json:"start_date"`
	EndDate   string      `json:"end_date"`
	Done      int         `json:"done"`
	Total     int         `json:"total"`
}

// Sprints lists sprints, of one project when projectID is not empty. The hub answers a bare array or {items|sprints}.
func (c *Client) Sprints(ctx context.Context, projectID string) ([]Sprint, error) {
	args := "{}"
	if projectID != "" {
		args = "{project_id:" + js(projectID) + "}"
	}
	var raw json.RawMessage
	if err := c.Run(ctx, "return await rt.list_sprints("+args+")", &raw); err != nil {
		return nil, err
	}
	var arr []Sprint
	if json.Unmarshal(raw, &arr) == nil {
		return arr, nil
	}
	var env struct {
		Items   []Sprint `json:"items"`
		Sprints []Sprint `json:"sprints"`
	}
	if err := json.Unmarshal(raw, &env); err != nil {
		return nil, fmt.Errorf("rt: sprints reply: %w", err)
	}
	if env.Items != nil {
		return env.Items, nil
	}
	return env.Sprints, nil
}

func js(v any) string { b, _ := json.Marshal(v); return string(b) }

// Projects lists projects.
func (c *Client) Projects(ctx context.Context) ([]Project, error) {
	var out []Project
	err := c.Run(ctx, "return await rt.list_projects({})", &out)
	return out, err
}

// Requests lists requests with the given statuses.
func (c *Client) Requests(ctx context.Context, status ...string) ([]Request, error) {
	var out struct {
		Items []Request `json:"items"`
	}
	err := c.Run(ctx, "return await rt.list_requests({status:"+js(status)+",fields:['code','title','status','priority','project_id','waiting_on','waiting_until','updated_at'],limit:200,exclude_paused:true})", &out)
	return out.Items, err
}

// Get returns one request in full.
func (c *Client) Get(ctx context.Context, id string) (Request, error) {
	var out Request
	err := c.Run(ctx, "return await rt.get_request({id:"+js(id)+"})", &out)
	return out, err
}

// Comment adds a comment.
func (c *Client) Comment(ctx context.Context, id, text string) error {
	return c.Run(ctx, "return await rt.add_comment({id:"+js(id)+",body:"+js(text)+"})", nil)
}

// Confirm closes a delivered request as accepted.
func (c *Client) Confirm(ctx context.Context, id, verification string, tests *TestRun) error {
	args := map[string]any{"id": id, "verification": verification}
	if tests != nil {
		args["tests"] = tests
	}
	return c.Run(ctx, "return await rt.confirm_delivery("+js(args)+")", nil)
}

// Run executes one JS snippet on the hub and decodes its JSON result into out (nil to skip).
func (c *Client) Run(ctx context.Context, code string, out any) error {
	args := map[string]any{"code": code}
	var all strings.Builder
	for page := 0; ; page++ {
		text, err := c.call(ctx, args)
		if err != nil {
			return err
		}
		var pg struct {
			Part   *string `json:"part"`
			Cursor string  `json:"next_cursor"`
		}
		if json.Unmarshal([]byte(text), &pg) != nil || pg.Part == nil {
			all.WriteString(text)
			break
		}
		all.WriteString(*pg.Part)
		if pg.Cursor == "" {
			break
		}
		if page > 400 {
			return errors.New("rt: reply has too many pages")
		}
		args = map[string]any{"cursor": pg.Cursor}
	}
	if out == nil {
		return nil
	}
	return json.Unmarshal(unwrap([]byte(all.String())), out)
}

func (c *Client) call(ctx context.Context, args map[string]any) (string, error) {
	body, _ := json.Marshal(map[string]any{"jsonrpc": "2.0", "id": 1, "method": "tools/call",
		"params": map[string]any{"name": "run", "arguments": args}})
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, c.URL, bytes.NewReader(body))
	if err != nil {
		return "", err
	}
	for k, v := range c.Headers {
		req.Header.Set(k, v)
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json, text/event-stream")
	hc := c.HTTP
	if hc == nil {
		hc = http.DefaultClient
	}
	res, err := hc.Do(req)
	if err != nil {
		return "", err
	}
	defer res.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(res.Body, 8<<20))
	if err != nil {
		return "", err
	}
	if res.StatusCode/100 != 2 {
		return "", fmt.Errorf("rt: HTTP %d", res.StatusCode)
	}
	return decodeReply(raw)
}

func decodeReply(raw []byte) (string, error) {
	if i := bytes.Index(raw, []byte("data:")); i >= 0 && !bytes.HasPrefix(bytes.TrimSpace(raw), []byte("{")) {
		raw = bytes.TrimSpace(raw[i+5:])
		if j := bytes.IndexByte(raw, '\n'); j >= 0 {
			raw = raw[:j]
		}
	}
	var rep struct {
		Error  *struct{ Message string } `json:"error"`
		Result struct {
			IsError bool `json:"isError"`
			Content []struct {
				Text string `json:"text"`
			} `json:"content"`
		} `json:"result"`
	}
	if err := json.Unmarshal(raw, &rep); err != nil {
		return "", fmt.Errorf("rt reply: %w", err)
	}
	if rep.Error != nil {
		return "", errors.New("rt: " + rep.Error.Message)
	}
	text := "null"
	if len(rep.Result.Content) > 0 {
		text = rep.Result.Content[0].Text
	}
	if rep.Result.IsError {
		return "", errors.New("rt: " + text)
	}
	return text, nil
}

func unwrap(b []byte) []byte {
	var env map[string]json.RawMessage
	if json.Unmarshal(b, &env) == nil && len(env) == 1 {
		if r, ok := env["result"]; ok {
			return r
		}
	}
	return b
}
