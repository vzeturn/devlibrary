package main

// RT-3590 slice 4: Go port of the old pda-sync oracle-win start/stop/status shell scripts. RT-2195 (ADR 0244): the persistent
// POS WIN oracle machine on EC2 (tagged rt=RT-2195 role=pos-oracle). The instance is stopped, never terminated, so
// its primary ENI keeps the MAC the SMILE licence is bound to. No inbound ports: reach it through SSM only.
// Usage: dlops oracle-win start|stop|status. Exit codes: 2 = not exactly one instance, 3 = MAC changed,
// 4 = SSM not online after 10 min, 64 = usage; an aws failure exits with aws's own code.

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
	"strings"
	"time"
)

// oracleRunner runs one external command. out captures stdout (stderr passes through); both merges stderr into the
// captured text. The code is the process exit code (-1 when it did not start).
type oracleRunner interface {
	out(name string, args ...string) (string, int)
	both(name string, args ...string) (string, int)
}

type execRunner struct{}

func exitOf(err error) int {
	if err == nil {
		return 0
	}
	var ee *exec.ExitError
	if errors.As(err, &ee) {
		return ee.ExitCode()
	}
	return -1
}

func (execRunner) out(name string, args ...string) (string, int) {
	c := exec.Command(name, args...)
	c.Stderr = os.Stderr
	b, err := c.Output()
	return string(b), exitOf(err)
}

func (execRunner) both(name string, args ...string) (string, int) {
	b, err := exec.Command(name, args...).CombinedOutput()
	return string(b), exitOf(err)
}

type oracleWin struct {
	r      oracleRunner
	region string
	mac    string
	sleep  func(time.Duration)
	stdout func(string)
	stderr func(string)
}

func newOracleWin(r oracleRunner) *oracleWin {
	return &oracleWin{
		r:      r,
		region: envNonEmpty("AWS_DEFAULT_REGION", "ap-southeast-1"),
		mac:    envNonEmpty("ORACLE_WIN_MAC", "06:ff:c5:23:48:3b"),
		sleep:  time.Sleep,
		stdout: func(s string) { fmt.Println(s) },
		stderr: func(s string) { fmt.Fprintln(os.Stderr, s) },
	}
}

func envNonEmpty(k, def string) string {
	if v := os.Getenv(k); v != "" {
		return v
	}
	return def
}

func (o *oracleWin) idArgs() []string {
	return []string{"ec2", "describe-instances", "--region", o.region,
		"--filters", "Name=tag:rt,Values=RT-2195", "Name=tag:role,Values=pos-oracle",
		"Name=instance-state-name,Values=pending,running,stopping,stopped",
		"--query", "Reservations[].Instances[].InstanceId", "--output", "text"}
}

func (o *oracleWin) showArgs(id string) []string {
	return []string{"ec2", "describe-instances", "--region", o.region, "--instance-ids", id,
		"--query", "Reservations[0].Instances[0].[InstanceId,State.Name,NetworkInterfaces[0].MacAddress,InstanceType]",
		"--output", "text"}
}

// one returns the single oracle instance id, or an exit code.
func (o *oracleWin) one() (string, int) {
	txt, rc := o.r.out("aws", o.idArgs()...)
	if rc != 0 {
		return "", rc
	}
	ids := strings.Fields(txt)
	if len(ids) != 1 {
		o.stderr(fmt.Sprintf("expected exactly one instance tagged rt=RT-2195 role=pos-oracle, found %d: %s", len(ids), strings.Join(ids, " ")))
		return "", 2
	}
	return ids[0], 0
}

// show returns the raw show line and its fields (id state mac type).
func (o *oracleWin) show(id string) (string, []string, int) {
	txt, rc := o.r.out("aws", o.showArgs(id)...)
	if rc != 0 {
		return "", nil, rc
	}
	return strings.TrimRight(txt, "\r\n"), strings.Fields(txt), 0
}

func field(f []string, i int) string {
	if i < len(f) {
		return f[i]
	}
	return ""
}

func (o *oracleWin) run(sub string) int {
	switch sub {
	case "start", "stop", "status":
	default:
		o.stderr("usage: dlops oracle-win start|stop|status")
		return 64
	}
	id, rc := o.one()
	if rc != 0 {
		return rc
	}
	switch sub {
	case "status":
		line, _, rc := o.show(id)
		if rc != 0 {
			return rc
		}
		o.stdout(line)
		txt, rc := o.r.out("aws", "cloudwatch", "describe-alarms", "--region", o.region,
			"--alarm-names", "rt-2195-pos-oracle-idle-stop",
			"--query", "MetricAlarms[0].[AlarmName,StateValue]", "--output", "text")
		if rc != 0 {
			return rc
		}
		o.stdout(strings.TrimRight(txt, "\r\n"))
		return 0
	case "stop":
		if _, rc := o.r.out("aws", "ec2", "stop-instances", "--region", o.region, "--instance-ids", id); rc != 0 {
			return rc
		}
		if _, rc := o.r.out("aws", "ec2", "wait", "instance-stopped", "--region", o.region, "--instance-ids", id); rc != 0 {
			return rc
		}
		_, f, rc := o.show(id)
		if rc != 0 {
			return rc
		}
		o.stdout(fmt.Sprintf("instance %s %s (%s) mac %s", id, field(f, 1), field(f, 3), field(f, 2)))
		return 0
	}
	// start
	if _, rc := o.r.out("aws", "ec2", "start-instances", "--region", o.region, "--instance-ids", id); rc != 0 {
		return rc
	}
	if _, rc := o.r.out("aws", "ec2", "wait", "instance-running", "--region", o.region, "--instance-ids", id); rc != 0 {
		return rc
	}
	_, f, rc := o.show(id)
	if rc != 0 {
		return rc
	}
	mac := field(f, 2)
	o.stdout(fmt.Sprintf("instance %s %s (%s) mac %s", id, field(f, 1), field(f, 3), mac))
	if mac != o.mac {
		o.stderr(fmt.Sprintf("MAC changed: expected %s, got %s; the SMILE licence will not verify on this machine", o.mac, mac))
		return 3
	}
	for i := 0; i < 60; i++ {
		// get-connection-status is live; describe-instance-information can still say Online from before the stop.
		txt, rc := o.r.out("aws", "ssm", "get-connection-status", "--region", o.region, "--target", id,
			"--query", "Status", "--output", "text")
		if rc != 0 {
			return rc
		}
		if strings.TrimSpace(txt) == "connected" {
			o.stdout("SSM connected")
			return 0
		}
		o.sleep(10 * time.Second)
	}
	o.stderr("running, but SSM not online after 10 min")
	return 4
}

func cmdOracleWin(args []string) error {
	sub := ""
	if len(args) > 0 {
		sub = args[0]
	}
	if rc := newOracleWin(execRunner{}).run(sub); rc != 0 {
		return exitCode(rc)
	}
	return nil
}
