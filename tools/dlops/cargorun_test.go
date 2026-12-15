package main

import (
	"reflect"
	"strings"
	"testing"
)

func TestScrubbedEnvNoSecret(t *testing.T) {
	got := scrubbedEnv(map[string]string{"PATH": "/bin", "HOME": "/h", "RUSTUP_HOME": "/r", "AGENT_HUB_ADMIN_TOKEN": "a", "GH_TOKEN": "g", "DL_AGENT_SQL_PASSWORD": "p", "AWS_SECRET_ACCESS_KEY": "k"}, "/t")
	want := []string{"PATH=/bin", "HOME=/h", "RUSTUP_HOME=/r", "CARGO_TARGET_DIR=/t", "CARGO_TERM_COLOR=never"}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("%v", got)
	}
}

func TestParseCargoTest(t *testing.T) {
	out := strings.Join([]string{
		"     Running unittests src/lib.rs (target/debug/deps/dl_x-1)",
		"test a::b ... ok",
		"test a::c ... FAILED",
		"failures:",
		"",
		"---- a::c stdout ----",
		"thread 'a::c' panicked: boom",
		"",
		"failures:",
		"    a::c",
		"",
		"test result: FAILED. 1 passed; 1 failed; 2 ignored; 0 measured; 0 filtered out",
		"   Doc-tests dl_x",
		"test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
	}, "\n")
	files, tests, failures := parseCargoTest(out)
	if files != (counts{1, 1, 0}) || tests != (counts{4, 1, 2}) {
		t.Fatalf("%v %v", files, tests)
	}
	want := []cargoFailure{{"unittests src/lib.rs", "a::c", "thread 'a::c' panicked: boom"}}
	if !reflect.DeepEqual(failures, want) {
		t.Fatalf("%v", failures)
	}
}

func TestOfflineBeforeDashes(t *testing.T) {
	if got := offlineArgs([]string{"clippy", "--workspace", "--", "-D", "warnings"}); !reflect.DeepEqual(got, []string{"clippy", "--offline", "--workspace", "--", "-D", "warnings"}) {
		t.Fatal(got)
	}
	if got := offlineArgs([]string{"test", "--workspace"}); !reflect.DeepEqual(got, []string{"test", "--offline", "--workspace"}) {
		t.Fatal(got)
	}
}
