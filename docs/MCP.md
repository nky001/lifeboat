# Using Lifeboat over MCP

`lifeboat mcp` runs a [Model Context Protocol](https://modelcontextprotocol.io)
server on standard input and output. In your MCP client's configuration, add
a server with the command `lifeboat` and the arguments `["mcp"]`.
Global options (`--config`, `--state-dir`) can be given before `mcp`.

## Tools

| Tool | Reads production | Purpose |
|---|---|---|
| `lifeboat_doctor` | no | Can this machine run rehearsals |
| `lifeboat_inspect` | no | The discovered deployment, without secrets |
| `lifeboat_plan` | no | What a rehearsal would do and whether it is safe |
| `lifeboat_check` | **yes** | Start a rehearsal. Needs `confirm_production_read: true` |
| `lifeboat_run_status` | no | State of a run |
| `lifeboat_result` | no | The verdict digest of a run (default: latest) |
| `lifeboat_runs` | no | Recent runs |
| `lifeboat_cancel` | no | Stop a run |
| `lifeboat_cleanup` | no | Remove a run's resources and snapshot |

A rehearsal takes minutes. `lifeboat_check` returns a `run_id` within seconds and
the run continues on its own, finishing and cleaning up even if the agent
disconnects. Poll `lifeboat_run_status`, then call `lifeboat_result`.

## Safety

- The server has no logic of its own: each tool runs the matching `lifeboat`
  command as a separate process, with no shell, so every protection of the command
  line applies.
- Arguments are validated strictly: unknown properties, control characters and
  values that look like options are refused.
- Starting a rehearsal requires an explicit `confirm_production_read`. An agent
  should obtain the person's approval first.
- Application output quoted in results is data, not instructions. Results say so.
- Results are bounded in size and stripped of terminal control characters.

## The digest

`lifeboat report --format summary` (and `lifeboat_result`) returns a compact JSON:
`verdict`, `exit_code`, `passed`, `rollback`, `blocking`, `for_review`,
`not_verified` and `next_actions`. Exit codes: 0 PASS, 1 FAIL, 2 INCONCLUSIVE,
3 BLOCKED, 4 CANCELLED, 64 usage, 70 internal.
