package main

import (
	"reflect"
	"strings"
	"testing"
	"time"
)

type call struct {
	name string
	args []string
}

type fakeRunner struct {
	calls []call
	reply func(c call) (string, int)
}

func (f *fakeRunner) rec(name string, args []string) (string, int) {
	c := call{name, args}
	f.calls = append(f.calls, c)
	return f.reply(c)
}
func (f *fakeRunner) out(name string, args ...string) (string, int)  { return f.rec(name, args) }
func (f *fakeRunner) both(name string, args ...string) (string, int) { return f.rec(name, args) }

func newTestOracle(r oracleRunner) (*oracleWin, *[]string, *[]string) {
	var so, se []string
	o := &oracleWin{r: r, region: "ap-southeast-1", mac: "06:ff:c5:23:48:3b", sleep: func(time.Duration) {},
		stdout: func(s string) { so = append(so, s) }, stderr: func(s string) { se = append(se, s) }}
	return o, &so, &se
}

func awsReply(ids, show, conn string) func(call) (string, int) {
	return func(c call) (string, int) {
		a := strings.Join(c.args, " ")
		switch {
		case strings.Contains(a, "Reservations[].Instances[]"):
			return ids + "\n", 0
		case strings.Contains(a, "Reservations[0]"):
			return show + "\n", 0
		case strings.Contains(a, "get-connection-status"):
			return conn + "\n", 0
		case strings.Contains(a, "describe-alarms"):
			return "rt-2195-pos-oracle-idle-stop\tOK\n", 0
		}
		return "", 0
	}
}

func TestOracleIDCommandLine(t *testing.T) {
	o, _, _ := newTestOracle(&fakeRunner{})
	want := []string{"ec2", "describe-instances", "--region", "ap-southeast-1", "--filters", "Name=tag:rt,Values=RT-2195",
		"Name=tag:role,Values=pos-oracle", "Name=instance-state-name,Values=pending,running,stopping,stopped",
		"--query", "Reservations[].Instances[].InstanceId", "--output", "text"}
	if !reflect.DeepEqual(o.idArgs(), want) {
		t.Fatalf("got %v", o.idArgs())
	}
}

func TestOracleStartOK(t *testing.T) {
	f := &fakeRunner{reply: awsReply("i-1", "i-1\trunning\t06:ff:c5:23:48:3b\tm5.xlarge", "connected")}
	o, so, _ := newTestOracle(f)
	if rc := o.run("start"); rc != 0 {
		t.Fatalf("rc %d", rc)
	}
	var kinds []string
	for _, c := range f.calls {
		kinds = append(kinds, c.args[0]+" "+c.args[1])
	}
	want := []string{"ec2 describe-instances", "ec2 start-instances", "ec2 wait", "ec2 describe-instances", "ssm get-connection-status"}
	if !reflect.DeepEqual(kinds, want) {
		t.Fatalf("got %v", kinds)
	}
	if f.calls[1].args[len(f.calls[1].args)-1] != "i-1" || f.calls[2].args[2] != "instance-running" {
		t.Fatalf("bad args %v %v", f.calls[1], f.calls[2])
	}
	if got := strings.Join(*so, "|"); got != "instance i-1 running (m5.xlarge) mac 06:ff:c5:23:48:3b|SSM connected" {
		t.Fatal(got)
	}
}

func TestOracleStartMacChanged(t *testing.T) {
	o, _, se := newTestOracle(&fakeRunner{reply: awsReply("i-1", "i-1\trunning\taa:bb\tm5.xlarge", "connected")})
	if rc := o.run("start"); rc != 3 || !strings.Contains((*se)[0], "MAC changed: expected 06:ff:c5:23:48:3b, got aa:bb") {
		t.Fatalf("rc %d %v", rc, *se)
	}
}

func TestOracleStartSSMTimeout(t *testing.T) {
	f := &fakeRunner{reply: awsReply("i-1", "i-1\trunning\t06:ff:c5:23:48:3b\tm5.xlarge", "connectionlost")}
	o, _, se := newTestOracle(f)
	if rc := o.run("start"); rc != 4 || (*se)[0] != "running, but SSM not online after 10 min" {
		t.Fatalf("rc %d %v", rc, *se)
	}
	n := 0
	for _, c := range f.calls {
		if c.args[0] == "ssm" {
			n++
		}
	}
	if n != 60 {
		t.Fatalf("polls %d", n)
	}
}

func TestOracleStopAndStatus(t *testing.T) {
	f := &fakeRunner{reply: awsReply("i-1", "i-1\tstopped\t06:ff:c5:23:48:3b\tm5.xlarge", "")}
	o, so, _ := newTestOracle(f)
	if rc := o.run("stop"); rc != 0 || f.calls[1].args[1] != "stop-instances" || f.calls[2].args[2] != "instance-stopped" {
		t.Fatalf("rc %d %v", rc, f.calls)
	}
	if (*so)[0] != "instance i-1 stopped (m5.xlarge) mac 06:ff:c5:23:48:3b" {
		t.Fatal(*so)
	}
	o2, so2, _ := newTestOracle(&fakeRunner{reply: awsReply("i-1", "i-1\tstopped\tm\tt", "")})
	if rc := o2.run("status"); rc != 0 || len(*so2) != 2 || !strings.HasPrefix((*so2)[1], "rt-2195-pos-oracle-idle-stop") {
		t.Fatalf("rc %d %v", rc, *so2)
	}
}

func TestOracleNotExactlyOne(t *testing.T) {
	for _, ids := range []string{"", "i-1 i-2"} {
		o, _, se := newTestOracle(&fakeRunner{reply: awsReply(ids, "", "")})
		if rc := o.run("stop"); rc != 2 || !strings.HasPrefix((*se)[0], "expected exactly one instance tagged rt=RT-2195 role=pos-oracle, found ") {
			t.Fatalf("%q rc %d %v", ids, rc, *se)
		}
	}
}

func TestOracleUsageAndAwsFailure(t *testing.T) {
	o, _, _ := newTestOracle(&fakeRunner{reply: awsReply("", "", "")})
	if o.run("bogus") != 64 || o.run("") != 64 {
		t.Fatal("usage")
	}
	o2, _, _ := newTestOracle(&fakeRunner{reply: func(call) (string, int) { return "", 254 }})
	if rc := o2.run("status"); rc != 254 {
		t.Fatalf("rc %d", rc)
	}
}

func TestOracleSchemaDockerLines(t *testing.T) {
	s := &oracleSchema{sqlDir: "/x/sql", tag: "2022-latest", name: "dl-oracle-schema-7", pw: "pw"}
	want := []string{"run", "-d", "--name", "dl-oracle-schema-7", "-e", "ACCEPT_EULA=Y", "-e", "MSSQL_SA_PASSWORD=pw",
		"-v", "/x/sql:/sql:ro", "mcr.microsoft.com/mssql/server:2022-latest"}
	if !reflect.DeepEqual(s.dockerRun(), want) {
		t.Fatalf("%v", s.dockerRun())
	}
	q := s.qArgs("-d", "SMILE_FO")
	if q[0] != "exec" || q[1] != "dl-oracle-schema-7" || q[len(q)-3] != "sh" || q[len(q)-2] != "-d" {
		t.Fatalf("%v", q)
	}
}

func TestTopLevelInsertCount(t *testing.T) {
	sql := "/* c\n*/\nCREATE TABLE a (x int)\nGO\nINSERT INTO a VALUES (1)\nGO\n-- note\nCREATE PROCEDURE p AS\nINSERT INTO a VALUES (2)\nGO\nBULK INSERT a FROM 'f'\n"
	if n := topLevelInsertCount(sql); n != 2 {
		t.Fatalf("got %d, want 2 (top-level INSERT + BULK; the procedure body is skipped)", n)
	}
	if rawInsertCount(sql) != 3 {
		t.Fatal("raw")
	}
}

func TestOracleSchemaRun(t *testing.T) {
	good := map[string]string{"SMILE_POS": "D=62\nFN=18\nIF=2\nP=365\nPK=122\nTF=5\nTR=2\nU=428\nV=3\n", "SMILE_FO": "D=5\nFN=23\nIF=1\nP=869\nPK=50\nTR=45\nU=545\nUQ=1\nV=34\n"}
	dir := t.TempDir()
	for _, f := range []string{"smile_pos_vendor_schema.sql", "smile_fo_vendor_schema.sql"} {
		writeFile(t, dir+"/"+f, "CREATE TABLE a (x int)\nGO\nCREATE PROCEDURE p AS\nINSERT INTO a VALUES (1)\nGO\n")
	}
	run := func(counts map[string]string, errLog string) (int, []string, *fakeRunner) {
		f := &fakeRunner{}
		f.reply = func(c call) (string, int) {
			a := strings.Join(c.args, " ")
			switch {
			case c.args[0] == "logs":
				return "SQL Server is now ready for client connections", 0
			case strings.Contains(a, "-i /sql/"):
				return errLog, 0
			case strings.Contains(a, "sys.objects"):
				for db, v := range counts {
					if strings.Contains(a, "-d "+db+" ") {
						return v, 0
					}
				}
			case strings.Contains(a, "GlobPara"):
				return "1\r\n2\r\n3\r\n4\r\n", 0
			}
			return "", 0
		}
		var so []string
		s := &oracleSchema{r: f, sqlDir: dir, tag: "t", name: "n", pw: "p", sleep: func(time.Duration) {}, now: time.Now,
			stdout: func(x string) { so = append(so, x) }, stderr: func(string) {}}
		rc := s.run()
		return rc, so, f
	}
	rc, so, f := run(good, "")
	if rc != 0 || so[len(so)-1] != "== RESULT: PASS" {
		t.Fatalf("rc %d %v", rc, so)
	}
	if last := f.calls[len(f.calls)-1]; last.name != "docker" || last.args[0] != "rm" {
		t.Fatalf("cleanup missing: %v", last)
	}
	bad := map[string]string{"SMILE_POS": "D=1\n", "SMILE_FO": good["SMILE_FO"]}
	if rc, so, _ := run(bad, ""); rc != 1 || so[len(so)-1] != "== RESULT: FAIL" {
		t.Fatalf("rc %d", rc)
	}
	if rc, _, _ := run(good, "Msg 102, Level 15, State 1\nbad"); rc != 1 {
		t.Fatalf("errs rc %d", rc)
	}
}
