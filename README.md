# repo-radar

AI coding agents keep bringing back deleted features. A renamed function can put cash payments back into checkout without matching a single retired identifier.

`repo-radar` is a single native Rust binary for Linux, macOS and Windows. Use **`sweep`** to find a feature across code, UI, docs, tests, config and scripts. Then commit a **tombstone** with the reason for removal, regex patterns and an optional semantic query. The Claude Code Stop hook and GitHub Action run **`check`** to block a return. The same checks are available over MCP stdio.

## Try it in 30 seconds

With [repo-radar installed](#install) and this repo checked out, run one command.

```sh
./examples/resurrection-demo/run-demo.sh
```

On Windows, use `.\examples\resurrection-demo\run-demo.ps1` in PowerShell.
The first semantic run needs extra time and network access to download MultilingualE5Small. Inference runs locally.

The [demo](examples/resurrection-demo/) compares the active card checkout with a rewritten fallback that lets a courier take banknotes. The expected result is zero regex matches and one semantic violation in `src/legacy_billing_fallback.py`. The checker exits `1`. The demo script exits `0` when it sees that result.

## Remove a feature across all six layers

```sh
repo-radar sweep . --topic "courier collects cash on delivery" --terms "cash_on_delivery,collectCash,PAY_AT_DOOR"
```

Review every matching line in each layer. A payment handler can disappear while a UI option, a test fixture, a help page, a flag or a migration script still enables the old flow. Layers are inferred from file names and paths.

- `sweep` reports **every term match in indexed text** and adds ranked semantic candidates. `--limit` caps only those additional candidates (default 12, maximum 50) when terms are supplied.
- Terms are case-insensitive literals. Short ASCII alphanumeric terms of up to three bytes match whole tokens. Prefix a regex with `re:`. Use the MCP `terms` array for expressions containing commas.
- Filter a sweep or search with `--layer code,ui`, `--exclude-layer tests` or `--glob "docs/**"`.

## Keep it removed

Create `.repo-radar-tombstones.toml` at the root of the project you want to guard.

```toml
[[tombstone]]
id = "cash-at-door"
reason = "Couriers no longer handle cash. Authorize a card before dispatch."
patterns = ['cash_on_delivery', 'collectCash', 'PAY_AT_DOOR']
semantic_query = "Courier collects cash from the customer at the door and gives change on delivery"
semantic_threshold = 0.83
allow_paths = ["docs/archive/**"]
```

```sh
repo-radar check .
repo-radar check . --json
repo-radar check . --config policy/removed.toml
```

Each rule needs a unique `id`, a `reason` and at least one pattern or semantic query. A match on either is enough. Patterns are case-insensitive Rust regexes by default. Use `lit:` for literals. Both checks and sweep terms fold Russian `ё` to `е`. Configuration paths are relative to the scanned root. The selected config excludes itself.

Semantic rules compare the query with indexed chunks using cosine similarity (default threshold `0.85`). Test the threshold against both removed and valid behavior before enforcing it. Similar code can produce false positives. Narrow exceptions with `allow_paths` globs or `ignore_layers`.

| `check` exit | Meaning |
| --- | --- |
| `0` | All rules completed and passed. |
| `1` | At least one violation. Inspect its rule ID, reason, path, line and snippet. Other rules may still be incomplete. |
| `2` | Configuration or runtime error, or incomplete rules with no known violations. |

`--lexical-only` skips the model. Use it for regex-only policies. It leaves semantic rules incomplete.

## Claude Code Stop hook

Install `repo-radar` on Claude's PATH. Copy the hook into the project you want to guard and merge [the Stop registration](integrations/claude-code/settings.example.json) into `.claude/settings.json`.

- **Linux and macOS** · Copy [tombstones-stop-hook.sh](integrations/claude-code/tombstones-stop-hook.sh) to `.claude/hooks/tombstones-stop-hook.sh`. Install `jq` or Python 3 for JSON handling.
- **Windows** · Copy [tombstones-stop-hook.ps1](integrations/claude-code/tombstones-stop-hook.ps1) to `.claude/hooks/tombstones-stop-hook.ps1`. Set the example's command to `powershell.exe -NoProfile -File .claude/hooks/tombstones-stop-hook.ps1` when launching from the project root. PowerShell 7 users can use `pwsh`.

The hook checks the event's working directory. With no tombstone file or when `stop_hook_active` is true it stays silent. A violation blocks the stop once and sends Claude the report. Runtime and config failures go to stderr without requesting a retry. Use CI to enforce a passing check.

## GitHub Action

After checkout, add the following step or copy [the PR and push workflow](.github/workflows/tombstones-example.yml).

```yaml
- uses: ax1zzdev/repo-radar@v0.1.0
  with:
    version: v0.1.0
    path: .
    config: .repo-radar-tombstones.toml
    lexical-only: 'false'
    build-from-source: 'false'
```

The Action verifies the release archive against `SHA256SUMS.txt`. A failed checksum stops the job. If the archive is unavailable or you select a source build, it builds the **action checkout** with Cargo. Keep the action ref and `version` aligned. Both nonzero check statuses fail the step.

## Search and index

```sh
repo-radar search . "where do we authorize cards?"
repo-radar search . authorize --mode lexical --layer code --limit 5
repo-radar index .
repo-radar index . --rebuild
```

Hybrid search combines SQLite FTS5 BM25 and local MultilingualE5Small embeddings. Choose `--mode hybrid|lexical|semantic`. Tags `lex`, `sem` and `both` show how each hit was found. Use `--context 1` through `4` or `--full` for more detail. All four CLI operations accept `--json`.

Each operation refreshes the index. Rebuild after restoring files with unchanged sizes and timestamps. The walker respects ignore files and skips common build outputs, binaries, files over 512 KiB and lines over 2,000 bytes. Treat the cache as source data. It contains indexed text.

Set `REPO_RADAR_CACHE_DIR` to a writable directory **outside the repository**. Otherwise the first nonempty base wins, with `repo-radar` appended. The order is `LOCALAPPDATA`, `XDG_CACHE_HOME`, then `~/Library/Caches` on macOS or `~/.cache` elsewhere. Per-repository databases live in `indexes/` and the shared model in `models/`.

## MCP and agent skills

Add this to a stdio client on any supported platform. Use the absolute path to the executable if the client doesn't inherit your PATH.

```json
{
  "mcpServers": {
    "repo-radar": {
      "command": "repo-radar",
      "args": ["mcp"]
    }
  }
}
```

Pass an absolute directory as `repo` to `radar_search`, `radar_sweep`, `radar_check_tombstones` or `radar_index_status`. The server keeps the model loaded across calls. Use `["--lexical-only", "mcp"]` to skip downloads. The tools read local files and sync the cache. Give access only to trusted clients.

Claude Code users can run `/plugin marketplace add ax1zzdev/repo-radar` and `/plugin install repo-radar@ax1zz` for the [agent skill](skills/repo-radar/SKILL.md), or install it across agents via `npx skills add ax1zzdev/repo-radar`. Install the binary and configure the Stop hook separately.

## Which tool fits?

| Tool | Best fit | Trade-off for deleted features |
| --- | --- | --- |
| grep / ripgrep | Instant exact or regex text search without an index | No semantic search, six-layer grouping or semantic tombstones |
| serena | LSP navigation, references and symbol edits across 40+ languages using Python, uv and language servers | No dedicated tombstone or cross-layer deletion workflow |
| xerj | One Rust binary with BM25, tree-sitter definitions for 36 languages, embeddings and 28 MCP tools for code, docs and data | No declarative tombstone gate or Claude Stop hook workflow |
| ck | One Rust binary for grep-style semantic and hybrid BM25 search with MCP | No declarative tombstones or six-layer feature sweep |
| repo-radar | Exhaustive term sweeps across six layers, regex and semantic tombstones, MCP, Claude Stop hook and CI | No tree-sitter AST, LSP call graph or symbol-level editing |

## Install

Download the matching archive from [GitHub Releases](https://github.com/ax1zzdev/repo-radar/releases), verify it against `SHA256SUMS.txt`, extract it and put `repo-radar` or `repo-radar.exe` on PATH. Release targets cover Linux x86-64 (glibc), macOS Intel and Apple silicon, and Windows x86-64. The native CLI and MCP server require no Docker, Python or Node runtime.

To build from a checkout, use Rust 1.96 and Cargo. On Ubuntu install `build-essential pkg-config libssl-dev ca-certificates`. On macOS install Xcode Command Line Tools. On Windows use Rust MSVC with Visual Studio C++ Build Tools and the Windows SDK. The build downloads ONNX Runtime.

```sh
cargo test --locked
cargo build --release --locked
cargo install --path . --locked
```

For an optional container, build with `docker build -t repo-radar .`. This example starts the stdio server. Use `/repo` as the tool's repository path.

```sh
docker run --rm -i -v "${PWD}:/repo:ro" -v repo-radar-cache:/cache repo-radar
```

[MIT License](LICENSE)<br>
Maintained by [Ax1zz](https://ax1zz.xyz).
