package main

// dl-agent speed check (RT-2078): perf check (PERF lines vs docs/perf/dl-agent-budgets.json),
// perf probe-e2e (the real binary against a local fake hub), perf run (the whole flow of the old
// dlops perf run). Local machine only, no SQL, no customers.

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	perfHeadroom   = 2.5
	perfBudgetFile = "docs/perf/dl-agent-budgets.json"
)

type perfValue struct {
	value float64
	unit  string
}

var perfLine = regexp.MustCompile(`(?m)^PERF ([a-z0-9_]+)=(-?[0-9.]+) (\S+)\s*$`)

func parsePerf(text string) map[string]perfValue {
	out := map[string]perfValue{}
	for _, m := range perfLine.FindAllStringSubmatch(text, -1) {
		v, err := strconv.ParseFloat(m[2], 64)
		if err != nil {
			continue
		}
		out[m[1]] = perfValue{v, m[3]}
	}
	return out
}

// lowestRuns keeps the lowest value per metric (timing noise only ever adds time).
func lowestRuns(runs []map[string]perfValue) map[string]perfValue {
	best := map[string]perfValue{}
	for _, run := range runs {
		for k, v := range run {
			if b, ok := best[k]; !ok || v.value < b.value {
				best[k] = v
			}
		}
	}
	return best
}

type perfRow struct {
	name, status, unit string
	value              *float64
	budget             float64
}

func jnum(v any) float64 {
	n, _ := v.(json.Number)
	f, _ := n.Float64()
	return f
}

func metricsOf(budgets *jobj) *jobj { m, _ := budgets.get("metrics").(*jobj); return m }

func comparePerf(budgets *jobj, measured map[string]perfValue, group string) []perfRow {
	var rows []perfRow
	m := metricsOf(budgets)
	if m == nil {
		return rows
	}
	for _, name := range m.keys {
		b, _ := m.get(name).(*jobj)
		if b == nil || (group != "all" && strOf(b, "group") != group) {
			continue
		}
		unit, budget := strOf(b, "unit"), jnum(b.get("budget"))
		v, ok := measured[name]
		if !ok {
			rows = append(rows, perfRow{name: name, status: "missing", budget: budget, unit: unit})
			continue
		}
		st := "ok"
		if v.value > budget {
			st = "OVER"
		}
		val := v.value
		rows = append(rows, perfRow{name: name, status: st, value: &val, budget: budget, unit: unit})
	}
	return rows
}

// ratchetBudgets lowers a budget to 2.5x the measured value (2 significant digits); never raises one.
func ratchetBudgets(budgets *jobj, measured map[string]perfValue) *jobj {
	next := budgets.copy()
	m := metricsOf(budgets).copy()
	for _, name := range m.keys {
		b := m.get(name).(*jobj).copy()
		m.set(name, b)
		v, ok := measured[name]
		if !ok {
			continue
		}
		lower, _ := strconv.ParseFloat(strconv.FormatFloat(v.value*perfHeadroom, 'g', 2, 64), 64)
		if lower < jnum(b.get("budget")) {
			b.set("budget", json.Number(strconv.FormatFloat(lower, 'f', -1, 64)))
		}
	}
	return next.set("metrics", m)
}

func fnum(f float64) string { return strconv.FormatFloat(f, 'f', -1, 64) }

func padEnd(s string, n int) string {
	if len(s) >= n {
		return s
	}
	return s + strings.Repeat(" ", n-len(s))
}

func cmdPerf(args []string) error {
	if len(args) == 0 {
		return errors.New("usage: dlops perf check|probe-e2e|run ...")
	}
	switch args[0] {
	case "check":
		return perfCheck(args[1:])
	case "probe-e2e":
		return perfProbe(args[1:])
	case "run":
		return perfRun(args[1:])
	}
	return fmt.Errorf("unknown perf command %q", args[0])
}

func perfCheck(args []string) error {
	group, doRatchet := "all", false
	var files []string
	for i := 0; i < len(args); i++ {
		switch args[i] {
		case "--group":
			i++
			if i < len(args) {
				group = args[i]
			}
		case "--ratchet":
			doRatchet = true
		default:
			files = append(files, args[i])
		}
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	path := filepath.Join(root, perfBudgetFile)
	raw, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	bv, err := parseOrdered(raw)
	if err != nil {
		return err
	}
	budgets, _ := bv.(*jobj)
	if budgets == nil {
		return errors.New("budgets file is not an object")
	}
	var runs []map[string]perfValue
	for _, f := range files {
		t, err := os.ReadFile(f)
		if err != nil {
			return err
		}
		runs = append(runs, parsePerf(string(t)))
	}
	measured := lowestRuns(runs)
	rows := comparePerf(budgets, measured, group)
	var bad []string
	for _, r := range rows {
		val := "-"
		if r.value != nil {
			val = fnum(*r.value)
		}
		fmt.Printf("%s %s %s / %s %s\n", padEnd(r.status, 7), padEnd(r.name, 40), val, fnum(r.budget), r.unit)
		if r.status == "OVER" || r.status == "missing" {
			bad = append(bad, r.name+" "+r.status)
		}
	}
	if doRatchet {
		if err := os.WriteFile(path, []byte(stringify(ratchetBudgets(budgets, measured), 2)+"\n"), 0o644); err != nil {
			return err
		}
		fmt.Println("budgets ratcheted down where the measurement allowed")
	}
	if len(bad) > 0 {
		fmt.Fprintf(os.Stderr, "perf check FAILED: %s\n", strings.Join(bad, ", "))
		return exitCode(1)
	}
	fmt.Println("perf check ok")
	return nil
}

// ---- fake hub (local stand-in for the DevLibrary hub, perf only) ----

type hubEvent struct {
	t    time.Time
	path string
}

type fakeHub struct {
	mu        sync.Mutex
	events    []hubEvent
	queue     []map[string]any
	srv       *http.Server
	url       string
	heartbeat int
}

func startFakeHub(heartbeatSeconds int) (*fakeHub, error) {
	h := &fakeHub{heartbeat: heartbeatSeconds}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return nil, err
	}
	h.url = "http://" + ln.Addr().String()
	h.srv = &http.Server{Handler: http.HandlerFunc(h.serve)}
	go h.srv.Serve(ln)
	return h, nil
}

func (h *fakeHub) serve(w http.ResponseWriter, r *http.Request) {
	io.Copy(io.Discard, r.Body)
	h.mu.Lock()
	h.events = append(h.events, hubEvent{time.Now(), r.URL.RequestURI()})
	out := map[string]any{}
	switch r.URL.RequestURI() {
	case "/v1/enroll":
		out = map[string]any{"agent_id": "agt_perf", "tenant": "perf", "site": "perf", "channel": "stable"}
	case "/v1/heartbeat":
		cmds := h.queue
		h.queue = nil
		if cmds == nil {
			cmds = []map[string]any{}
		}
		out = map[string]any{"server_time": time.Now().Unix(), "channel": "stable", "heartbeat_seconds": h.heartbeat, "commands": cmds, "update_check": false}
	}
	h.mu.Unlock()
	b, _ := json.Marshal(out)
	w.Header().Set("content-type", "application/json")
	w.Write(b)
}

func (h *fakeHub) find(pred func(string) bool) (time.Time, bool) {
	h.mu.Lock()
	defer h.mu.Unlock()
	for _, e := range h.events {
		if pred(e.path) {
			return e.t, true
		}
	}
	return time.Time{}, false
}

func (h *fakeHub) enqueue(c map[string]any) { h.mu.Lock(); h.queue = append(h.queue, c); h.mu.Unlock() }
func (h *fakeHub) reset()                   { h.mu.Lock(); h.events = nil; h.mu.Unlock() }
func (h *fakeHub) count(path string) int {
	h.mu.Lock()
	defer h.mu.Unlock()
	n := 0
	for _, e := range h.events {
		if e.path == path {
			n++
		}
	}
	return n
}
func (h *fakeHub) close() { h.srv.Shutdown(context.Background()) }

func waitFor(h *fakeHub, pred func(string) bool, d time.Duration) (time.Time, error) {
	end := time.Now().Add(d)
	for time.Now().Before(end) {
		if t, ok := h.find(pred); ok {
			return t, nil
		}
		time.Sleep(2 * time.Millisecond)
	}
	return time.Time{}, errors.New("timeout")
}

func ms(d time.Duration) float64 { return float64(d.Nanoseconds()) / 1e6 }

func perfOut(name string, v float64, unit string) { fmt.Printf("PERF %s=%.3f %s\n", name, v, unit) }

// psSample returns the RSS (KiB) and CPU seconds of a pid; ps prints [[hh:]mm:]ss[.ff].
func psSample(pid int) (float64, float64, error) {
	b, err := exec.Command("ps", "-o", "rss=,time=", "-p", strconv.Itoa(pid)).Output()
	if err != nil {
		return 0, 0, err
	}
	f := strings.Fields(string(b))
	if len(f) < 2 {
		return 0, 0, fmt.Errorf("unexpected ps output")
	}
	rss, _ := strconv.ParseFloat(f[0], 64)
	cpu := 0.0
	for _, p := range strings.Split(f[1], ":") {
		v, _ := strconv.ParseFloat(p, 64)
		cpu = cpu*60 + v
	}
	return rss, cpu, nil
}

// perfProbe: cold start, heartbeat cadence, command acknowledgement, RSS and idle CPU of the real
// binary against the local fake hub. Usage: dlops perf probe-e2e <dl-agent binary> [idle seconds].
func perfProbe(args []string) error {
	if len(args) < 1 {
		return errors.New("usage: dlops perf probe-e2e <dl-agent binary> [idle seconds]")
	}
	bin, idle := args[0], 60.0
	if len(args) > 1 {
		idle, _ = strconv.ParseFloat(args[1], 64)
	}
	hub, err := startFakeHub(5)
	if err != nil {
		return err
	}
	defer hub.close()
	data, err := os.MkdirTemp("", "dl-perf-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(data)
	env := append(os.Environ(), "DL_AGENT_DATA="+data)
	en := exec.Command(bin, "enroll", "--hub", hub.url, "--code", "PERF-CODE", "--data", data)
	en.Env = env
	if out, err := en.CombinedOutput(); err != nil {
		return fmt.Errorf("enroll: %w: %s", err, out)
	}
	hub.reset()
	t0 := time.Now()
	child := exec.Command(bin, "run", "--data", data)
	child.Env = env
	if err := child.Start(); err != nil {
		return err
	}
	defer func() {
		child.Process.Signal(os.Interrupt)
		child.Process.Kill()
		child.Wait()
		time.Sleep(300 * time.Millisecond)
	}()
	first, err := waitFor(hub, func(p string) bool { return p == "/v1/heartbeat" }, 20*time.Second)
	if err != nil {
		return err
	}
	perfOut("cold_start_process_to_first_heartbeat", ms(first.Sub(t0)), "ms")
	// Command acknowledgement: queue a sys.ping at a random point of the heartbeat cycle; the time
	// from queueing to its result reaching the hub. Several rounds, median and worst.
	var acks []float64
	for i := 0; i < 6; i++ {
		time.Sleep(time.Duration(rand63n(4000)) * time.Millisecond)
		id := fmt.Sprintf("ping-%d", i)
		from := time.Now()
		hub.enqueue(map[string]any{"id": id, "kind": "sys.ping", "module": "sys", "args": map[string]any{}, "expires_at": 4102444800})
		res, err := waitFor(hub, func(p string) bool { return strings.Contains(p, "/v1/commands/"+id+"/result") }, 30*time.Second)
		if err != nil {
			return err
		}
		acks = append(acks, ms(res.Sub(from)))
	}
	sort.Float64s(acks)
	perfOut("command_ack_median", acks[len(acks)/2], "ms")
	perfOut("command_ack_worst", acks[len(acks)-1], "ms")
	// Idle: RSS and CPU seconds over a quiet window.
	time.Sleep(2 * time.Second)
	_, cpuA, err := psSample(child.Process.Pid)
	if err != nil {
		return err
	}
	time.Sleep(time.Duration(idle * float64(time.Second)))
	rssB, cpuB, err := psSample(child.Process.Pid)
	if err != nil {
		return err
	}
	perfOut("peak_rss_idle", rssB/1024, "MiB")
	perfOut("idle_cpu_per_minute", (cpuB-cpuA)/idle*60*1000, "ms")
	perfOut("heartbeats_seen", float64(hub.count("/v1/heartbeat")), "count")
	return nil
}

func rand63n(n int64) int64 { return time.Now().UnixNano() % n }

// perfRun: in-process loop timings (cargo test, 3 runs, lowest counts) against the budgets; with
// --e2e also the release binary against a local fake hub. Heavy: run it through heavy.sh.
func perfRun(args []string) error {
	e2e := false
	var extra []string
	for _, a := range args {
		switch a {
		case "--e2e":
			e2e = true
		case "--ratchet":
			extra = append(extra, "--ratchet")
		default:
			return fmt.Errorf("unknown %s", a)
		}
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	out, err := os.MkdirTemp("", "dlops-perf-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(out)
	sh := func(name string, a ...string) ([]byte, error) {
		c := exec.Command(name, a...)
		c.Dir = root
		return c.CombinedOutput()
	}
	linePat := regexp.MustCompile(`(?m)^.*?(PERF [a-z0-9_]*=[0-9.]* [A-Za-z]*)$`)
	var files []string
	for i := 1; i <= 3; i++ {
		o, _ := sh("cargo", "test", "--release", "-p", "dl-agent", "perf_", "--", "--include-ignored", "--nocapture", "--test-threads=1")
		var sb strings.Builder
		for _, m := range linePat.FindAllStringSubmatch(string(o), -1) {
			sb.WriteString(m[1] + "\n")
		}
		f := filepath.Join(out, fmt.Sprintf("core%d.txt", i))
		if err := os.WriteFile(f, []byte(sb.String()), 0o644); err != nil {
			return err
		}
		files = append(files, f)
	}
	group := "core"
	if e2e {
		group = "all"
		if o, err := sh("cargo", "build", "--release", "-p", "dl-agent-bin"); err != nil {
			return fmt.Errorf("cargo build: %w: %s", err, o)
		}
		bin := filepath.Join(root, "target/release/dl-agent")
		self, _ := os.Executable()
		o, err := sh(self, "perf", "probe-e2e", bin, "60")
		if err != nil {
			return fmt.Errorf("probe-e2e: %w: %s", err, o)
		}
		text := strings.Replace(string(o), "PERF idle_cpu_per_minute=", "PERF idle_cpu_per_minute_e2e=", 1)
		st, err := os.Stat(bin)
		if err != nil {
			return err
		}
		text += fmt.Sprintf("PERF release_binary_size=%.3f MiB\n", float64(st.Size())/1048576)
		f := filepath.Join(out, "e2e.txt")
		if err := os.WriteFile(f, []byte(text), 0o644); err != nil {
			return err
		}
		files = append(files, f)
	}
	return perfCheck(append(append([]string{"--group", group}, extra...), files...))
}
