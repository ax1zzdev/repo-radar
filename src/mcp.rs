use crate::{
    audit,
    index::{Embedder, Filter, Index},
    search::{self, Mode, SearchOptions},
    text::LAYERS,
};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, BufRead, Read, Write},
    path::PathBuf,
    time::Instant,
};

const MAX_FRAME: u64 = 1024 * 1024;

#[derive(Deserialize)]
struct Filters {
    #[serde(default)]
    layers: Vec<String>,
    #[serde(default)]
    exclude_layers: Vec<String>,
    glob: Option<String>,
}

impl Filters {
    fn build(self) -> Result<Filter> {
        Filter::new(self.layers, self.exclude_layers, self.glob.as_deref())
    }
}

#[derive(Deserialize)]
struct SearchArgs {
    repo: PathBuf,
    query: String,
    #[serde(default)]
    mode: Mode,
    #[serde(flatten)]
    filters: Filters,
    limit: Option<usize>,
    context_lines: Option<usize>,
}

#[derive(Deserialize)]
struct SweepArgs {
    repo: PathBuf,
    topic: String,
    #[serde(default)]
    terms: Vec<String>,
    #[serde(flatten)]
    filters: Filters,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct CheckArgs {
    repo: PathBuf,
    config_path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct IndexArgs {
    repo: PathBuf,
    #[serde(default)]
    rebuild: bool,
}

fn tool(name: &str, description: &str, required: &[&str], properties: Value) -> Value {
    json!({
        "name": name, "description": description,
        "annotations": {
            "readOnlyHint": name != "radar_index_status",
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        },
        "inputSchema": {"type": "object", "required": required, "properties": properties, "additionalProperties": false}
    })
}

fn schemas() -> Value {
    let repo = json!({"type": "string", "description": "Repository root directory"});
    let layers = json!({"type": "array", "items": {"type": "string", "enum": LAYERS}});
    let limit = json!({"type": "integer", "minimum": 0, "maximum": 50, "default": 12});
    json!({"tools": [
        tool("radar_search", "Search code and docs with BM25 and multilingual embeddings.",
            &["repo", "query"], json!({
                "repo": repo, "query": {"type": "string"},
                "mode": {"type": "string", "enum": ["hybrid", "lexical", "semantic"], "default": "hybrid"},
                "layers": layers, "exclude_layers": layers, "glob": {"type": "string"},
                "limit": limit, "context_lines": {"type": "integer", "minimum": 1, "maximum": 4, "default": 2}
            })),
        tool("radar_sweep", "Find all term matches and related passages, grouped by layer.",
            &["repo", "topic"], json!({
                "repo": repo, "topic": {"type": "string"},
                "terms": {"type": "array", "items": {"type": "string"}, "description": "Literals or re: patterns"},
                "layers": layers, "exclude_layers": layers, "glob": {"type": "string"}, "limit": limit
            })),
        tool("radar_check_tombstones", "Check repository rules for removed features.",
            &["repo"], json!({"repo": repo, "config_path": {"type": "string"}})),
        tool("radar_index_status", "Sync or rebuild the index and show counts, model and cache size.",
            &["repo"], json!({"repo": repo, "rebuild": {"type": "boolean", "default": false}}))
    ]})
}

fn content(text: String) -> Value {
    json!({"content": [{"type": "text", "text": text.trim_end()}]})
}

fn call(params: Value, lexical_only: bool, embedder: &mut Embedder) -> Result<Value> {
    let name = params["name"].as_str().context("missing tool name")?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    Ok(match name {
        "radar_search" => {
            let args: SearchArgs = serde_json::from_value(args)?;
            let opts = SearchOptions {
                filter: args.filters.build()?,
                mode: if lexical_only {
                    Mode::Lexical
                } else {
                    args.mode
                },
                limit: args.limit.unwrap_or(12),
                context: args.context_lines.unwrap_or(2),
                full: false,
            };
            content(search::search(&args.repo, &args.query, opts, embedder)?.text())
        }
        "radar_sweep" => {
            let args: SweepArgs = serde_json::from_value(args)?;
            content(
                audit::sweep(
                    &args.repo,
                    &args.topic,
                    &args.terms,
                    args.filters.build()?,
                    args.limit.unwrap_or(12),
                    !lexical_only,
                    embedder,
                )?
                .text(),
            )
        }
        "radar_check_tombstones" => {
            let args: CheckArgs = serde_json::from_value(args)?;
            let result = audit::check(
                &args.repo,
                args.config_path.as_deref(),
                !lexical_only,
                embedder,
            )?;
            let mut response = content(result.text());
            response["structuredContent"] = json!({
                "passed": result.exit_code() == 0,
                "violations": result.violations,
                "incomplete": result.incomplete
            });
            response
        }
        "radar_index_status" => {
            let args: IndexArgs = serde_json::from_value(args)?;
            let start = Instant::now();
            let mut index = Index::open(&args.repo)?;
            let sync = index.sync(embedder, !lexical_only, args.rebuild)?;
            let status = index.status(&sync, !lexical_only, start.elapsed())?;
            content(serde_json::to_string(&status)?)
        }
        _ => bail!("unknown tool {name}"),
    })
}

fn error(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

fn dispatch(request: Value, lexical_only: bool, embedder: &mut Embedder) -> Option<Value> {
    let id = request.get("id");
    let method = request["method"].as_str();
    if request["jsonrpc"] != "2.0"
        || method.is_none()
        || id.is_some_and(|id| !(id.is_number() || id.is_string() || id.is_null()))
    {
        return Some(error(Value::Null, -32600, "invalid request"));
    }
    // Notifications, including notifications/initialized, have no response.
    let id = id?.clone();
    let result = match method.unwrap() {
        "initialize" => {
            let requested = request["params"]["protocolVersion"].as_str();
            let protocol = match requested {
                Some(version @ ("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")) => {
                    version
                }
                _ => "2025-11-25",
            };
            json!({"protocolVersion": protocol, "capabilities": {"tools": {}},
                "serverInfo": {"name": "repo-radar", "version": env!("CARGO_PKG_VERSION")}})
        }
        "tools/list" => schemas(),
        "tools/call" => match call(request["params"].clone(), lexical_only, embedder) {
            Ok(result) => result,
            Err(err) => {
                let message = format!("{err:#}");
                json!({"isError": true, "content": [{"type": "text", "text": message}]})
            }
        },
        "ping" => json!({}),
        _ => return Some(error(id, -32601, "method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn read_frame(reader: &mut impl BufRead) -> Result<Option<(Vec<u8>, bool)>> {
    let mut line = String::new();
    loop {
        line.clear();
        if reader.take(MAX_FRAME + 1).read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if line.len() as u64 > MAX_FRAME {
            bail!("MCP frame too large")
        }
        if !line.trim().is_empty() {
            break;
        }
    }
    if let Some((key, value)) = line.split_once(':')
        && key.eq_ignore_ascii_case("content-length")
    {
        let size = value.trim().parse::<u64>()?;
        if size > MAX_FRAME {
            bail!("MCP frame too large")
        }
        let mut headers = 0;
        loop {
            line.clear();
            if reader.take(8193).read_line(&mut line)? == 0 {
                bail!("incomplete MCP headers")
            }
            headers += line.len();
            if headers > 8192 {
                bail!("MCP headers too large")
            }
            if line.trim().is_empty() {
                break;
            }
        }
        let mut body = vec![0; size as usize];
        reader.read_exact(&mut body)?;
        Ok(Some((body, true)))
    } else {
        Ok(Some((line.into_bytes(), false)))
    }
}

pub fn serve(lexical_only: bool) -> Result<()> {
    let mut output = io::BufWriter::new(protocol_output()?);
    let mut input = io::stdin().lock();
    let mut model = Embedder::default();
    while let Some((body, framed)) = read_frame(&mut input)? {
        let response = match serde_json::from_slice(&body) {
            Ok(request) => dispatch(request, lexical_only, &mut model),
            Err(_) => Some(error(Value::Null, -32700, "parse error")),
        };
        if let Some(response) = response {
            let bytes = serde_json::to_vec(&response)?;
            if framed {
                write!(output, "Content-Length: {}\r\n\r\n", bytes.len())?;
            }
            output.write_all(&bytes)?;
            if !framed {
                output.write_all(b"\n")?;
            }
            output.flush()?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn protocol_output() -> io::Result<File> {
    use std::{ffi::c_void, os::windows::io::BorrowedHandle};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(kind: u32) -> *mut c_void;
        fn SetStdHandle(kind: u32, handle: *mut c_void) -> i32;
    }
    unsafe extern "C" {
        fn _dup2(from: i32, to: i32) -> i32;
    }
    const STDOUT: u32 = -11i32 as u32;
    const STDERR: u32 = -12i32 as u32;
    // Before loading any native dependencies, reserve a private protocol handle
    // and route incidental Rust/Win32 and C-runtime stdout to stderr.
    unsafe {
        let stdout = GetStdHandle(STDOUT);
        let stderr = GetStdHandle(STDERR);
        if stdout.is_null() || stdout == (-1isize as *mut c_void) {
            return Err(io::Error::last_os_error());
        }
        let protocol = BorrowedHandle::borrow_raw(stdout).try_clone_to_owned()?;
        if _dup2(2, 1) != 0 || SetStdHandle(STDOUT, stderr) == 0 {
            return Err(io::Error::other("failed to isolate MCP stdout"));
        }
        Ok(File::from(protocol))
    }
}

#[cfg(unix)]
fn protocol_output() -> io::Result<File> {
    use std::os::fd::{AsFd, BorrowedFd};
    unsafe extern "C" {
        fn dup2(from: i32, to: i32) -> i32;
    }
    let protocol = io::stdout().as_fd().try_clone_to_owned()?;
    // The borrowed descriptors are live for the entire server process.
    let stderr = unsafe { BorrowedFd::borrow_raw(2) };
    use std::os::fd::AsRawFd;
    if unsafe { dup2(stderr.as_raw_fd(), 1) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(File::from(protocol))
}
