# repo-radar

A single Windows x64 Rust executable for repository search, feature sweeps, and tombstone checks. The same search engine runs over MCP stdio.

```powershell
repo-radar index .
repo-radar search . "как работает оплата звёздами" --exclude-layer tests
repo-radar search . sendInvoice --mode lexical --glob "obertka/**" --limit 5
repo-radar sweep . --topic "оплата звёздами Telegram Stars" --terms "stars,xtr,звезд,sendInvoice,pre_checkout"
repo-radar check .
```

- Search defaults to hybrid, 12 results and two preview lines. Set `--mode hybrid|semantic|lexical`, `--context 1..4`, or `--full` as needed. Tags `both`, `lex`, and `sem` show which candidate lists contained a hit.
- Use `--layer code,ui,docs,tests,config,scripts`, `--exclude-layer tests`, or `--glob "docs/**"` to filter search and sweep. All CLI operations except `mcp` accept `--json`.
- Sweep terms are case-insensitive substrings with Russian `ё` folded to `е`. Prefix a term with `re:` for a Rust regex. Whole-token matching applies to short ASCII terms such as `XTR`. Use the MCP array for regexes containing commas. Sweep shows every matching line and caps the additional semantic candidates with `--limit`.
- `--lexical-only` skips model loading. The first semantic run downloads MultilingualE5Small. A download or inference failure reports lexical fallback. MCP keeps its model session warm between tool calls.

SQLite files live in `%LOCALAPPDATA%\repo-radar\indexes` and the model is shared under `%LOCALAPPDATA%\repo-radar\models`. Set `REPO_RADAR_CACHE_DIR` to override the cache root with a directory outside the indexed repository. Files are checked for additions, modifications, and removals on each run. Size and modification time gate content hashing. Use `index <repo> --rebuild` after restoring files with preserved timestamps. The walker respects ignore files and skips common build outputs, binaries, files over 512 KiB and lines over 2,000 bytes. Eligible environment files contribute variable names, with sample/template files indexed as text.

## Tombstones

Save a configuration such as this as `.repo-radar-tombstones.toml` at the repository root. Use `check <repo> --config path/to/file.toml` to select a different file. Relative configuration paths are resolved from the repository root.

```toml
[[tombstone]]
id = "telegram-stars"
reason = "Telegram Stars payments were removed"
patterns = ['\bXTR\b', 'sendInvoice', 'pre_checkout_query', 'звезд']
allow_paths = ["docs/archive/**"]
ignore_layers = ["tests"]
# Optional. The threshold is cosine similarity and defaults to 0.85.
# semantic_query = "Оплата покупок через Telegram Stars"
# semantic_threshold = 0.85
```

Patterns are case-insensitive regexes with `ё` folded to `е`. Use `lit:` for a literal. Check exits 0 when clean, 1 when violations are found, and 2 for configuration/runtime errors or an incomplete semantic check with no known violations.

## MCP

```json
{
  "mcpServers": {
    "repo-radar": {
      "command": "C:\\Users\\Ax1zz\\.cargo\\bin\\repo-radar.exe",
      "args": ["mcp"]
    }
  }
}
```

The server supports standard newline-delimited JSON-RPC and replies in Content-Length framing to framed requests. It lists `radar_search`, `radar_sweep`, `radar_check_tombstones`, and `radar_index_status`. Add `--lexical-only` to the server arguments for model-free operation.

## Build

Run `cargo test --locked` and `cargo build --release --locked` with Rust MSVC and the Visual Studio C++ Build Tools. The build downloads a static ONNX Runtime. The wrapper runs the installed executable or falls back to `target\release\repo-radar.exe`.
