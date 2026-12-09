# Rehearsing the way back

A rehearsal tells you whether the new version works on your data. It does not
tell you whether you can go back if it misbehaves after release. Many upgrades
rewrite data in a way the old version cannot read, and by then the old version's
own backup is out of date. `--rollback` rehearses that too, before you commit.

```sh
lifeboat check --candidate app=shelf:2.1 --rollback          # report it
lifeboat check --candidate app=shelf:2.1 --rollback=require  # fail on it
```

Or set `rehearsal.rollback = "check"` / `"require"` in `lifeboat.toml`.

## What happens

1. The candidate runs on the copy of production data, as usual, and is observed.
2. The upgraded databases are exported from the candidate (still on isolated
   networks, never production).
3. The candidate is stopped. The **original images** are started on that
   upgraded data and observed with the same checks as the baseline.
4. The result is compared with the baseline.

## Result

| Status | Meaning |
|---|---|
| SAFE | The old version works on the upgraded data, as the baseline did |
| UNSAFE | It does not: missing data, failed checks or integrity problems |
| UNVERIFIED | Lifeboat could not test it (for example, no PostgreSQL database) |
| NOT APPLICABLE | No image changed |

With `check`, findings are advisory and never change the verdict. With
`require`, UNSAFE fails the run and UNVERIFIED is INCONCLUSIVE: a rollback you
required but could not confirm is not treated as safe.

## Limits

- Only PostgreSQL data is exported and restored. Anything else is reported in
  the "not verified" list.
- File volumes are cloned from production as they were, not from the candidate.
- It shows what the old version does with the upgraded database, not how
  long a real rollback would take.

UNSAFE does not mean do not upgrade. It means the upgrade is one-way, so take a
backup you have restored before, and plan expand-and-contract migrations if you
need to be able to go back.
