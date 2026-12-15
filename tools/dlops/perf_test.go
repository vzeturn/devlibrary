package main

import "testing"

const testBudgets = `{"metrics":{"a":{"budget":10,"unit":"ms","group":"core"},"b":{"budget":5,"unit":"us","group":"e2e"}}}`

func budgets(t *testing.T) *jobj {
	v, err := parseOrdered([]byte(testBudgets))
	if err != nil {
		t.Fatal(err)
	}
	return v.(*jobj)
}

func TestParsePerfAndLowest(t *testing.T) {
	r1 := parsePerf("noise\nPERF a=12.5 ms\nPERF b=1.0 us\n")
	r2 := parsePerf("PERF a=8.25 ms\n")
	l := lowestRuns([]map[string]perfValue{r1, r2})
	if l["a"] != (perfValue{8.25, "ms"}) || l["b"].value != 1 {
		t.Fatalf("%+v", l)
	}
}

func statuses(rows []perfRow) []string {
	var s []string
	for _, r := range rows {
		s = append(s, r.status)
	}
	return s
}

func TestCompareOverMissingAndGroup(t *testing.T) {
	b := budgets(t)
	if got := statuses(comparePerf(b, parsePerf("PERF a=11 ms\n"), "all")); len(got) != 2 || got[0] != "OVER" || got[1] != "missing" {
		t.Fatalf("%v", got)
	}
	if got := statuses(comparePerf(b, parsePerf("PERF a=9 ms\n"), "core")); len(got) != 1 || got[0] != "ok" {
		t.Fatalf("%v", got)
	}
}

func TestRatchetLowersNeverRaises(t *testing.T) {
	b := budgets(t)
	next := ratchetBudgets(b, parsePerf("PERF a=2 ms\nPERF b=9 us\n"))
	m := metricsOf(next)
	if jnum(m.get("a").(*jobj).get("budget")) != 5 || jnum(m.get("b").(*jobj).get("budget")) != 5 {
		t.Fatal(stringify(next, 0))
	}
	if jnum(metricsOf(b).get("a").(*jobj).get("budget")) != 10 {
		t.Fatal("input mutated")
	}
}

func TestStringifyMatchesJS(t *testing.T) {
	v, _ := parseOrdered([]byte(`{"z":[],"a":{},"n":[1,{"k":"x\u00e9\n"}],"t":true,"f":1.5,"nil":null}`))
	want := "{\n  \"z\": [],\n  \"a\": {},\n  \"n\": [\n    1,\n    {\n      \"k\": \"x\u00e9\\n\"\n    }\n  ],\n  \"t\": true,\n  \"f\": 1.5,\n  \"nil\": null\n}"
	if got := stringify(v, 2); got != want {
		t.Fatalf("got:\n%s", got)
	}
}
