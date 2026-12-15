package main

import (
	"encoding/json"
	"strings"
	"testing"
)

func cell(object, status, feature, reason string) string {
	r := ""
	if reason != "" {
		r = `,"reason":"` + reason + `"`
	}
	return `{"object":"` + object + `","status":"` + status + `","feature":"` + feature + `","missing_columns":[]` + r + `}`
}

func runGaps(t *testing.T, sites ...string) map[string]any {
	out, err := coverageGaps([]byte(`{"sites":[` + strings.Join(sites, ",") + `]}`))
	if err != nil {
		t.Fatal(err)
	}
	var m map[string]any
	if err := json.Unmarshal([]byte(out), &m); err != nil {
		t.Fatal(err)
	}
	return m
}

func TestOneBatchPerProjectOptionalExplained(t *testing.T) {
	a := `{"agent_id":"a","cells":[` + strings.Join([]string{cell("P.dbo.A", "missing", "pda-sync:x", ""), cell("P.dbo.B", "missing", "pda-sync:y", ""), cell("F.dbo.C", "missing", "pms:z", ""), cell("P.dbo.Opt", "optional_absent", "pda-sync:x", "by design")}, ",") + `]}`
	b := `{"agent_id":"b","cells":[` + strings.Join([]string{cell("P.dbo.A", "missing", "pda-sync:x", ""), cell("P.dbo.Opt", "optional_absent", "pda-sync:x", "by design")}, ",") + `]}`
	out := runGaps(t, a, b)
	if n := len(out["gaps"].([]any)); n != 3 {
		t.Fatalf("gaps %d", n)
	}
	bs := out["batches"].([]any)
	if bs[0].(map[string]any)["marker"] != "[schema-gap-batch:pda-order]" || bs[1].(map[string]any)["marker"] != "[schema-gap-batch:smile-pms]" {
		t.Fatalf("%v", bs)
	}
	objs := bs[0].(map[string]any)["objects"].([]any)
	if len(objs) != 2 || objs[0] != "P.dbo.A" || objs[1] != "P.dbo.B" {
		t.Fatalf("%v", objs)
	}
	ex := out["explained"].([]any)
	if len(ex) != 1 || ex[0].(map[string]any)["object"] != "P.dbo.Opt" || ex[0].(map[string]any)["sites"] != 2.0 {
		t.Fatalf("%v", ex)
	}
}

func TestNoGapsNoBatches(t *testing.T) {
	out := runGaps(t, `{"agent_id":"a","cells":[`+cell("P.dbo.A", "present", "pda-sync:x", "")+`]}`)
	if len(out["batches"].([]any)) != 0 {
		t.Fatal("expected no batches")
	}
}

func TestLocaleCompareOrder(t *testing.T) {
	if localeCompare("a", "B") >= 0 || localeCompare("P.dbo.A", "P.dbo.B") >= 0 || localeCompare("x", "x") != 0 {
		t.Fatal("order")
	}
}
