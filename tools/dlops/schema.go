package main

// SMILE schema coverage tools: coverage-gaps (RT-1216, RT-1573) and expected-objects (RT-1215).

import (
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"
)

type strSet struct {
	order []string
	seen  map[string]bool
}

func newSet() *strSet { return &strSet{seen: map[string]bool{}} }
func (s *strSet) add(v string) {
	if !s.seen[v] {
		s.seen[v] = true
		s.order = append(s.order, v)
	}
}

// collateRank approximates ICU root collation for the ASCII object names: punctuation, then
// digits, then letters (case-insensitive at the first level, lower case first on a tie).
func collateRank(r rune) (int, rune) {
	const punct = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$ "
	switch {
	case r >= '0' && r <= '9':
		return 1000, r
	case r >= 'a' && r <= 'z':
		return 2000, r
	case r >= 'A' && r <= 'Z':
		return 2000, r + 32
	}
	if i := strings.IndexRune(punct, r); i >= 0 {
		return i, r
	}
	return 3000, r
}

// localeCompare mirrors String.prototype.localeCompare for plain object names.
func localeCompare(a, b string) int {
	ra, rb := []rune(a), []rune(b)
	for i := 0; i < len(ra) && i < len(rb); i++ {
		ca, la := collateRank(ra[i])
		cb, lb := collateRank(rb[i])
		if ca != cb {
			return ca - cb
		}
		if la != lb {
			return int(la) - int(lb)
		}
	}
	if len(ra) != len(rb) {
		return len(ra) - len(rb)
	}
	for i := range ra { // tertiary: lower case first
		if ra[i] != rb[i] {
			if ra[i] > rb[i] {
				return -1
			}
			return 1
		}
	}
	return 0
}

type gapEntry struct {
	marker, object, status string
	missing                any
	features, agents       *strSet
}

type explEntry struct {
	object, status string
	reason         any
	hasReason      bool
	features       *strSet
	agents         *strSet
}

func strs(s *strSet) []any {
	out := make([]any, len(s.order))
	for i, v := range s.order {
		out[i] = v
	}
	return out
}

// coverageGaps turns the POST /admin/schema/coverage answer into a de-duplicated gap list, one
// entry per object ranked by how many sites miss it, plus per-project batches and the objects a
// site lacks by design (cell status optional_absent, ADR 0184).
func coverageGaps(in []byte) (string, error) {
	v, err := parseOrdered(in)
	if err != nil {
		return "", err
	}
	root, _ := v.(*jobj)
	if root == nil {
		return "", errors.New("coverage answer is not an object")
	}
	sites, _ := root.get("sites").([]any)
	var gapKeys, explKeys []string
	gaps, expl := map[string]*gapEntry{}, map[string]*explEntry{}
	for _, s := range sites {
		site, _ := s.(*jobj)
		if site == nil {
			continue
		}
		agent := strOf(site, "agent_id")
		cells, _ := site.get("cells").([]any)
		for _, cv := range cells {
			c, _ := cv.(*jobj)
			if c == nil {
				continue
			}
			status, object, feature := strOf(c, "status"), strOf(c, "object"), strOf(c, "feature")
			if status == "present" {
				continue
			}
			if status == "optional_absent" {
				e := expl[object]
				if e == nil {
					e = &explEntry{object: object, status: status, reason: c.get("reason"), hasReason: c.has("reason"), features: newSet(), agents: newSet()}
					expl[object] = e
					explKeys = append(explKeys, object)
				}
				e.features.add(feature)
				e.agents.add(agent)
				continue
			}
			mc := strList(c.get("missing_columns"))
			key := object + "|" + status + "|" + strings.Join(mc, ",")
			g := gaps[key]
			if g == nil {
				g = &gapEntry{marker: "[schema-gap:" + object + "]", object: object, status: status, missing: c.get("missing_columns"), features: newSet(), agents: newSet()}
				gaps[key] = g
				gapKeys = append(gapKeys, key)
			}
			g.features.add(feature)
			g.agents.add(agent)
		}
	}
	type gapRow struct {
		g       *gapEntry
		sites   int
		project string
		obj     *jobj
	}
	var rows []gapRow
	for _, k := range gapKeys {
		g := gaps[k]
		project := "pda-order"
		for _, f := range g.features.order {
			if !strings.HasPrefix(f, "pda-sync") {
				project = "smile-pms"
			}
		}
		if len(g.features.order) == 0 {
			project = "pda-order"
		}
		n := len(g.agents.order)
		prio := "low"
		if n >= 3 {
			prio = "high"
		} else if n == 2 {
			prio = "normal"
		}
		o := newObj().set("marker", g.marker).set("object", g.object).set("status", g.status).set("missing_columns", g.missing).
			set("features", strs(g.features)).set("sites", n).set("project", project).set("priority", prio)
		rows = append(rows, gapRow{g, n, project, o})
	}
	sort.SliceStable(rows, func(i, j int) bool {
		if rows[i].sites != rows[j].sites {
			return rows[i].sites > rows[j].sites
		}
		return localeCompare(rows[i].g.object, rows[j].g.object) < 0
	})
	gapList := []any{}
	projSet := map[string]bool{}
	var projects []string
	for _, r := range rows {
		gapList = append(gapList, r.obj)
		if !projSet[r.project] {
			projSet[r.project] = true
			projects = append(projects, r.project)
		}
	}
	sort.Strings(projects)
	batches := []any{}
	for _, p := range projects {
		objs, marks := []any{}, []any{}
		max := 0
		for _, r := range rows {
			if r.project == p {
				objs = append(objs, r.g.object)
				marks = append(marks, r.g.marker)
				if r.sites > max {
					max = r.sites
				}
			}
		}
		batches = append(batches, newObj().set("marker", "[schema-gap-batch:"+p+"]").set("project", p).set("objects", objs).set("markers", marks).set("sites", max))
	}
	type explRow struct {
		e *explEntry
		o *jobj
	}
	var er []explRow
	for _, k := range explKeys {
		e := expl[k]
		o := newObj().set("object", e.object).set("status", e.status)
		if e.hasReason {
			o.set("reason", e.reason)
		}
		o.set("features", strs(e.features)).set("sites", len(e.agents.order))
		er = append(er, explRow{e, o})
	}
	sort.SliceStable(er, func(i, j int) bool {
		a, b := len(er[i].e.agents.order), len(er[j].e.agents.order)
		if a != b {
			return a > b
		}
		return localeCompare(er[i].e.object, er[j].e.object) < 0
	})
	explained := []any{}
	for _, r := range er {
		explained = append(explained, r.o)
	}
	out := newObj().set("gaps", gapList).set("batches", batches).set("explained", explained)
	return stringify(out, 1) + "\n", nil
}

func readJSONFile(root, p string) (*jobj, error) {
	b, err := os.ReadFile(filepath.Join(root, p))
	if err != nil {
		return nil, err
	}
	v, err := parseOrdered(b)
	if err != nil {
		return nil, fmt.Errorf("%s: %w", p, err)
	}
	o, _ := v.(*jobj)
	if o == nil {
		return nil, fmt.Errorf("%s: not an object", p)
	}
	return o, nil
}

// expectedObjects builds the expected-objects list of the schema coverage matrix (RT-1215) from
// the manifests the agents already ship: the body of POST /v1/admin/schema/coverage.
func expectedObjects(root string, agentIDs []string) (string, error) {
	manifest, err := readJSONFile(root, "crates/dl-agent-pms/assets/ops-manifest.json")
	if err != nil {
		return "", err
	}
	catalog, err := readJSONFile(root, "crates/dl-agent-pda-sync/assets/catalog/sync-catalog.json")
	if err != nil {
		return "", err
	}
	expected := []any{}
	seen := map[string]bool{}
	add := func(item *jobj) {
		k := stringify(item, 0)
		if !seen[k] {
			seen[k] = true
			expected = append(expected, item)
		}
	}
	ops, _ := manifest.get("ops").([]any)
	for _, ov := range ops {
		op, _ := ov.(*jobj)
		if op == nil || !truthy(op.get("target_db")) {
			continue
		}
		calls, _ := op.get("calls").([]any)
		for _, cv := range calls {
			c, _ := cv.(*jobj)
			if c == nil {
				continue
			}
			feature := "pms:" + strOf(op, "name")
			if truthy(c.get("proc")) {
				add(newObj().set("feature", feature).set("database", op.get("target_db")).set("routine", c.get("proc")))
			}
			if sel, _ := c.get("select").(*jobj); sel != nil && truthy(sel) {
				cols := newSet()
				colVals := map[string]any{}
				put := func(v any) {
					k := stringify(v, 0)
					if !cols.seen[k] {
						colVals[k] = v
					}
					cols.add(k)
				}
				cs, _ := sel.get("columns").([]any)
				for _, x := range cs {
					put(x)
				}
				ws, _ := sel.get("where").([]any)
				for _, w := range ws {
					wo, _ := w.(*jobj)
					if wo != nil {
						put(wo.get("column"))
					} else {
						put(nil)
					}
				}
				columns := []any{}
				for _, k := range cols.order {
					columns = append(columns, colVals[k])
				}
				add(newObj().set("feature", feature).set("database", op.get("target_db")).set("table", sel.get("table")).set("columns", columns))
			}
		}
	}
	tables, _ := catalog.get("tables").([]any)
	for _, tv := range tables {
		t, _ := tv.(*jobj)
		if t == nil || !truthy(t.get("used_by_pda")) {
			continue
		}
		item := newObj().set("feature", "pda-sync:class-"+strings.Trim(stringify(t.get("class"), 0), "\"")).set("database", "SMILE_POS").set("table", t.get("table"))
		if truthy(t.get("optional_on_site")) {
			r, _ := t.get("optional_reason").(string)
			if strings.TrimSpace(r) == "" {
				return "", fmt.Errorf("sync-catalog.json: %s is optional_on_site without an optional_reason", strOf(t, "table"))
			}
			item.set("optional_reason", r)
		}
		add(item)
	}
	out := newObj().set("expected", expected)
	if len(agentIDs) > 0 {
		ids := make([]any, len(agentIDs))
		for i, a := range agentIDs {
			ids[i] = a
		}
		out.set("agent_ids", ids)
	}
	return stringify(out, 1) + "\n", nil
}

// truthy follows JS truthiness for parsed JSON values.
func truthy(v any) bool {
	switch x := v.(type) {
	case nil:
		return false
	case bool:
		return x
	case string:
		return x != ""
	case interface{ Float64() (float64, error) }:
		f, _ := x.Float64()
		return f != 0
	}
	return true
}

func cmdSchema(args []string) error {
	if len(args) == 0 {
		return errors.New("usage: dlops schema coverage-gaps < answer.json | expected-objects [agent_id ...]")
	}
	switch args[0] {
	case "coverage-gaps":
		in, err := io.ReadAll(os.Stdin)
		if err != nil {
			return err
		}
		out, err := coverageGaps(in)
		if err != nil {
			return err
		}
		fmt.Print(out)
	case "expected-objects":
		root, err := repoRoot()
		if err != nil {
			return err
		}
		out, err := expectedObjects(root, args[1:])
		if err != nil {
			return err
		}
		fmt.Print(out)
	default:
		return fmt.Errorf("unknown schema command %q", args[0])
	}
	return nil
}
