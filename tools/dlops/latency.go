package main

// Latency probe (RT-1161, RT-1232): log in to the azolo-demo-pms tenant that is wired to dl-agent
// at SR and time read-only GET routes end to end. Response bodies carry real guest data: they are
// never printed or stored, only status, size and timing. GET routes only: never add a write here
// (pos.check.pay has no dry-run, RT-1161).

import (
	"bytes"
	"crypto/hmac"
	"crypto/sha1"
	"encoding/base32"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"io"
	"math"
	"net/http"
	"os"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

func latencyAPI() string {
	if v := os.Getenv("LATENCY_PROBE_API"); v != "" {
		return v
	}
	return "https://azolo-demo-pms.pms.id.vn/api/v1"
}

// totp is RFC 6238 (SHA-1, 30 s, 6 digits) from a base32 seed.
func totp(seed string, nowMs int64) (string, error) {
	s := strings.ToUpper(strings.Join(strings.Fields(strings.TrimRight(seed, "=")), ""))
	key, err := base32.StdEncoding.WithPadding(base32.NoPadding).DecodeString(s)
	if err != nil {
		return "", fmt.Errorf("TOTP seed is not base32")
	}
	var ctr [8]byte
	binary.BigEndian.PutUint64(ctr[:], uint64(nowMs/30000))
	m := hmac.New(sha1.New, key)
	m.Write(ctr[:])
	h := m.Sum(nil)
	o := h[19] & 15
	code := (binary.BigEndian.Uint32(h[o:o+4]) & 0x7fffffff) % 1000000
	return fmt.Sprintf("%06d", code), nil
}

// percentile is the nearest-rank percentile of an unsorted sample (p in 0..100); ok=false when empty.
func percentile(samples []float64, p float64) (float64, bool) {
	if len(samples) == 0 {
		return 0, false
	}
	s := append([]float64(nil), samples...)
	sort.Float64s(s)
	rank := int(math.Ceil(p / 100 * float64(len(s))))
	if rank < 1 {
		rank = 1
	}
	if rank > len(s) {
		rank = len(s)
	}
	return s[rank-1], true
}

type latSummary struct {
	N   int      `json:"n"`
	P50 *float64 `json:"p50"`
	P95 *float64 `json:"p95"`
	P99 *float64 `json:"p99"`
}

func summarize(samples []float64) latSummary {
	r := func(p float64) *float64 {
		v, ok := percentile(samples, p)
		if !ok {
			return nil
		}
		v = math.Round(v*10) / 10
		return &v
	}
	return latSummary{N: len(samples), P50: r(50), P95: r(95), P99: r(99)}
}

func needEnv(name string) (string, error) {
	v := os.Getenv(name)
	if v == "" {
		return "", fmt.Errorf("missing env %s (DevLibrary cloud kit / ~/.config/rt-kits)", name)
	}
	return v, nil
}

func latPost(path string, body any) (map[string]any, error) {
	b, _ := json.Marshal(body)
	r, err := http.Post(latencyAPI()+path, "application/json", bytes.NewReader(b))
	if err != nil {
		return nil, err
	}
	defer r.Body.Close()
	t, _ := io.ReadAll(r.Body)
	if r.StatusCode < 200 || r.StatusCode > 299 {
		return nil, fmt.Errorf("%s answered %d", path, r.StatusCode)
	}
	var m map[string]any
	if err := json.Unmarshal(t, &m); err != nil {
		return nil, err
	}
	return m, nil
}

func str(m map[string]any, k string) string { s, _ := m[k].(string); return s }

func foLogin() (string, error) {
	var vals [3]string
	for i, n := range []string{"AZOLO_DEMO_VIRTUAL_CLERK_LOGIN", "AZOLO_DEMO_VIRTUAL_CLERK_PASSWORD"} {
		v, err := needEnv(n)
		if err != nil {
			return "", err
		}
		vals[i] = v
	}
	a, err := latPost("/auth/login", map[string]any{"loginName": vals[0], "password": vals[1]})
	if err != nil {
		return "", err
	}
	if mfa, _ := a["mfaRequired"].(bool); !mfa {
		return str(a, "accessToken"), nil
	}
	seed, err := needEnv("AZOLO_DEMO_VIRTUAL_CLERK_TOTP_SECRET")
	if err != nil {
		return "", err
	}
	code, err := totp(seed, time.Now().UnixMilli())
	if err != nil {
		return "", err
	}
	b, err := latPost("/auth/mfa/verify", map[string]any{"mfaToken": a["mfaToken"], "code": code})
	if err != nil {
		return "", err
	}
	return str(b, "accessToken"), nil
}

func posLogin() (string, error) {
	pin, err := needEnv("AZOLO_DEMO_POS_CASHIER_PIN")
	if err != nil {
		return "", err
	}
	r, err := latPost("/pos/auth/login", map[string]any{"pin": pin, "rvcNo": 1})
	if err != nil {
		return "", err
	}
	if t := str(r, "accessToken"); t != "" {
		return t, nil
	}
	return str(r, "token"), nil
}

type timedResult struct {
	ms     float64
	status int
	bytes  int
	code   string
}

// timedGet is one timed GET; the body is read (so transfer time counts) and dropped.
func timedGet(path, token string) (timedResult, error) {
	t0 := time.Now()
	req, _ := http.NewRequest("GET", latencyAPI()+path, nil)
	if token != "" {
		req.Header.Set("authorization", "Bearer "+token)
	}
	r, err := http.DefaultClient.Do(req)
	if err != nil {
		return timedResult{}, err
	}
	defer r.Body.Close()
	buf, _ := io.ReadAll(r.Body)
	res := timedResult{ms: float64(time.Since(t0).Microseconds()) / 1000, status: r.StatusCode, bytes: len(buf)}
	if r.StatusCode < 200 || r.StatusCode > 299 {
		var j map[string]any
		if json.Unmarshal(buf, &j) == nil {
			if s := str(j, "reason"); s != "" {
				res.code = s
			} else {
				res.code = str(j, "code")
			}
		}
	}
	return res, nil
}

type latRoute struct {
	Name string   `json:"name"`
	Auth string   `json:"-"`
	Path string   `json:"path"`
	Ops  []string `json:"ops"`
}

// latRoutes maps route -> the dl-agent ops it fans out to on an agent tenant (azolo-pms apps/api).
var latRoutes = []latRoute{
	{"health", "", "/../../health", []string{}},
	{"fo.hotelDate.get", "pos", "/pos/hotel-date", []string{"fo.hotelDate.get"}},
	{"pos.menu.items", "pos", "/pos/menu/items?menuNo=1", []string{"pos.menu.items"}},
	{"pos.check.list", "pos", "/pos/terminal/checks", []string{"pos.check.list"}},
	{"fo.inhouse.list", "fo", "/workspace/frontdesk/today?blocks=inHouse", []string{"fo.hotelDate.get", "fo.inhouse.list"}},
	{"fo.reservation.list", "fo", "/reservations", []string{"fo.hotelDate.get", "fo.reservation.list", "fo.inhouse.list"}},
	{"frontdesk.today", "fo", "/workspace/frontdesk/today", []string{"fo.hotelDate.get", "fo.arrivals.expected", "fo.departures.expected", "fo.inhouse.list"}},
	{"dashboard.overview", "fo", "/dashboard/overview", []string{"fo.dashboard.today", "fo.hotelDate.get", "fo.arrivals.expected", "fo.departures.expected", "fo.inhouse.list", "fo.dashboard.houseMix", "fo.dashboard.rooms"}},
}

type latOut struct {
	Name   string         `json:"name"`
	Path   string         `json:"path"`
	Ops    []string       `json:"ops"`
	Errors map[string]int `json:"errors"`
	Seq    *latSummary    `json:"seq,omitempty"`
	Par10  *latSummary    `json:"par10,omitempty"`
	Stop   string         `json:"stopped,omitempty"`
}

type latReport struct {
	API     string    `json:"api"`
	Start   string    `json:"start"`
	Samples int       `json:"samples"`
	GapMs   int       `json:"gapMs"`
	Routes  []*latOut `json:"routes"`
	End     string    `json:"end,omitempty"`
}

type prober struct {
	mu     sync.Mutex
	tokens map[string]string
}

func (p *prober) token(auth string, force bool) (string, error) {
	if auth == "" {
		return "", nil
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if !force && p.tokens[auth] != "" {
		return p.tokens[auth], nil
	}
	var t string
	var err error
	if auth == "pos" {
		t, err = posLogin()
	} else {
		t, err = foLogin()
	}
	if err != nil {
		return "", err
	}
	p.tokens[auth] = t
	return t, nil
}

func (p *prober) one(r latRoute) (timedResult, error) {
	tok, err := p.token(r.Auth, false)
	if err != nil {
		return timedResult{}, err
	}
	res, err := timedGet(r.Path, tok)
	if err == nil && res.status == 401 && r.Auth != "" {
		if tok, err = p.token(r.Auth, true); err != nil {
			return timedResult{}, err
		}
		res, err = timedGet(r.Path, tok)
	}
	return res, err
}

// pause keeps a long gap's connection warm with untimed /health calls (the API's 5 s read cache
// outlives a 4 s keep-alive, so every sample would pay a fresh TLS handshake).
func pause(ms int) {
	for left := ms; left > 0; left -= 2000 {
		d := left
		if d > 2000 {
			d = 2000
		}
		time.Sleep(time.Duration(d) * time.Millisecond)
		if ms > 3000 && left > 2000 {
			timedGet("/../../health", "")
		}
	}
}

func cmdLatency(args []string) error {
	n, gap, only := 200, 150, ""
	for i := 0; i < len(args); i++ {
		if i+1 >= len(args) || !strings.HasPrefix(args[i], "--") {
			continue
		}
		switch args[i] {
		case "--samples":
			n, _ = strconv.Atoi(args[i+1])
		case "--gap":
			gap, _ = strconv.Atoi(args[i+1])
		case "--only":
			only = args[i+1]
		}
		i++
	}
	want := map[string]bool{}
	for _, s := range strings.Split(only, ",") {
		if s != "" {
			want[s] = true
		}
	}
	api := os.Getenv("LATENCY_PROBE_API")
	if api == "" {
		api = "azolo-demo-pms"
	}
	rep := latReport{API: api, Start: time.Now().UTC().Format("2006-01-02T15:04:05.000Z"), Samples: n, GapMs: gap, Routes: []*latOut{}}
	p := &prober{tokens: map[string]string{}}
	for _, route := range latRoutes {
		if len(want) > 0 && !want[route.Name] {
			continue
		}
		out := &latOut{Name: route.Name, Path: route.Path, Ops: route.Ops, Errors: map[string]int{}}
		note := func(r timedResult) {
			k := strconv.Itoa(r.status)
			if r.code != "" {
				k += " " + r.code
			}
			out.Errors[k]++
		}
		for i := 0; i < 5; i++ {
			if _, err := p.one(route); err != nil {
				return err
			}
		}
		var seq []float64
		streak := 0
		for i := 0; i < n; i++ {
			r, err := p.one(route)
			if err != nil {
				return err
			}
			if r.status < 400 {
				seq = append(seq, r.ms)
				streak = 0
			} else {
				note(r)
				if streak++; streak >= 5 {
					out.Stop = "five errors in a row"
					break
				}
			}
			if r.ms > 5000 {
				out.Stop = "sample over 5 s"
				break
			}
			pause(gap)
		}
		s := summarize(seq)
		out.Seq = &s
		burst := make([]timedResult, 10)
		var wg sync.WaitGroup
		var berr error
		for i := range burst {
			wg.Add(1)
			go func(i int) {
				defer wg.Done()
				r, err := p.one(route)
				if err != nil {
					berr = err
				}
				burst[i] = r
			}(i)
		}
		wg.Wait()
		if berr != nil {
			return berr
		}
		var ok []float64
		for _, r := range burst {
			if r.status >= 400 {
				note(r)
			} else {
				ok = append(ok, r.ms)
			}
		}
		s10 := summarize(ok)
		out.Par10 = &s10
		rep.Routes = append(rep.Routes, out)
		fmt.Fprintf(os.Stderr, "%s: n=%d p50=%s p95=%s\n", route.Name, s.N, fmtP(s.P50), fmtP(s.P95))
	}
	rep.End = time.Now().UTC().Format("2006-01-02T15:04:05.000Z")
	b, _ := json.MarshalIndent(rep, "", " ")
	fmt.Println(string(b))
	return nil
}

func fmtP(p *float64) string {
	if p == nil {
		return "null"
	}
	return strconv.FormatFloat(*p, 'f', -1, 64)
}
