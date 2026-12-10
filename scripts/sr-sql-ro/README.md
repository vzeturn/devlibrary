# Read-only SQL login `ai_ro` on the AWS demo SQL Server (RT-2698)

Used to measure `dbo.rptReservMasterList` (the proc behind `fo.reservation.list`) on database `SMILE_FO`.

## What ai_ro can do

- `EXECUTE` and `VIEW DEFINITION` on `dbo.rptReservMasterList`, `SHOWPLAN`, `CONNECT`. No role membership.
- It cannot read or write tables directly. The vendor's diagram procs that `public` may execute are denied to `ai_ro` only.
- Credentials: dev-library cloud kit, keys `SR_SQL_RO_USER` and `SR_SQL_RO_PASSWORD`. A copy stays on the host in
  `/root/ai_ro.pw` (root only).

## Run

Needs AWS credentials allowed to `ssm:SendCommand` in `ap-southeast-1`, and for provisioning the RT hub token used by
`kit-put.py`. The host is found by the EC2 tag `Name=azolo-demo-sql` (set `INSTANCE_ID` to override); the
CloudFormation stack `azolo-demo-host` did not exist in the account on 2026-12-10.

```sh
scripts/sr-sql-ro/provision.sh                          # create (if missing), grant, check denials, set the kit keys
scripts/sr-sql-ro/measure.sh                            # STATISTICS TIME/IO, 92-day and 7-day windows
scripts/sr-sql-ro/measure.sh 11/17/2026:11/24/2026      # another window
scripts/sr-sql-ro/measure.sh --plan                     # estimated plan, the proc does not run
scripts/sr-sql-ro/agent-logs.sh [YYYY-MM-DD]            # fo.reservation.list in the dl-agent log, per day and minute
```

`provision.sh` is safe to rerun: it never changes the password of an existing login. The password is generated on the
host and comes back encrypted with a one-time key, so it is not in SSM command text or output in clear.
Only statistics and plan lines are returned, never result rows.

`agent-logs.sh` needs no SQL login: it reads `/srv/agent/data/logs/agent*.log` of the demo dl-agent (container
`dlagent` on the same host) and returns only counts, error codes and milliseconds, never log lines (RT-2720).

## Remove

As an administrator on the host, in `SMILE_FO`: `DROP USER ai_ro; DROP LOGIN ai_ro;`, then delete `/root/ai_ro.pw` and
the two kit keys.

## Findings, 2026-12-10

- One proc call: about 1 s CPU and elapsed (warm), the same logical reads for any window (`FolioTransaction` is
  aggregated in full: 43902 reads; `Profile` 13270, `Folio` 6617, `AdditionalName` 5361).
- The 92-day window returns more than the agent's 10000-row cap, so the API reads it in halves: 13 sequential calls
  (6 rejected `RESULT_TOO_LARGE`), 15.6 s in the agent log for one `GET /reservations`.
- `@sToDate` means midnight at the start of that day, so each first half loses its last day: the halved read returned
  8733 of 18740 rows.
