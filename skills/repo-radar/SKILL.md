---
name: repo-radar
description: Use repo-radar to trace a feature across code, UI, docs, tests, config and scripts, then check whether a change brings back deleted behavior.
---

Work from the repository root. Use the installed CLI or the corresponding MCP
tools with an absolute `repo` directory.

1. Read `.repo-radar-tombstones.toml` if present. Keep the reasons and allowed paths in mind.
2. Run `repo-radar sweep . --topic "collect cash at delivery" --terms "cash_on_delivery,collectCash"`
   with the actual behavior and known identifiers. Review each layer. Term matches are exhaustive
   within the index. Additional semantic candidates need review.
3. Follow up with `repo-radar search . "where is the order settled" --layer code`
   or inspect the reported files directly.
4. When rules exist, run `repo-radar check . --json`. Report the rule ID, reason,
   path and line of each violation. Check any incomplete rules even when violations exist.
   Preserve the replacement behavior and rerun after edits. Do not relax rules to clear a failure.

Exit 0 means clean, 1 means violations, and 2 means incomplete or failed.
The MCP equivalents are `radar_sweep`, `radar_search` and `radar_check_tombstones`.
Use `radar_index_status` with `rebuild: true` after restoring files with preserved timestamps.
