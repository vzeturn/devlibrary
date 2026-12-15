# RT-3190 report
Status: NEEDS_CONTEXT (verification pending)
- Worktree already had commit 4974ada (known-diffs.txt: kitchen-print tmpTrnInfo flags for items_move/merge/transfer + sent-line qty refusal). I made no new edits.
- Could not read the failed job j-20261214T015020-01b56f log: the E1 guard denied a further status poll. Not verified that 4974ada covers all 4 failures.
- Re-run submitted: job j-20261214T015857-83d602 (sha 4974ada, parity_replay_live + parity_oracle_live). Not waited.
- Next: when green (rc=0, 0 failed) acceptance is met; if red, add only explained known-diffs rows.
- item_qty sent_qty_decrease: owner decision whether the agent splits like POS WIN; not decided.
- Gate items (9) not individually checked yet.
