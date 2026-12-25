use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Fixture {
    base: PathBuf,
    parent: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let parent = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-fixtures");
        fs::create_dir_all(&parent).unwrap();
        let parent = parent.canonicalize().unwrap();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = parent.join(format!(
            "{}-{nonce}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let repo = base.join("repo");
        fs::create_dir_all(&repo).unwrap();
        Self { base, parent, repo }
    }

    fn file(&self, path: &str, contents: &str) {
        let path = self.repo.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_repo-radar"));
        command.env("REPO_RADAR_CACHE_DIR", self.base.join("cache"));
        command.arg("--lexical-only");
        command
    }

    fn run(&self, operation: &str, args: &[&str], code: i32) -> Value {
        let Output {
            status,
            stdout,
            stderr,
        } = self
            .command()
            .arg(operation)
            .arg(&self.repo)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&stderr)
        );
        serde_json::from_slice(&stdout)
            .unwrap_or_else(|err| panic!("{err}: {}", String::from_utf8_lossy(&stdout)))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Ok(path) = self.base.canonicalize()
            && path.parent() == Some(&self.parent)
        {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[test]
fn cache_precedence_and_empty_variables() {
    let fixture = Fixture::new();
    let local = fixture.base.join("local");
    let xdg = fixture.base.join("xdg");
    let home = fixture.base.join("home");
    #[cfg(target_os = "macos")]
    let fallback = home.join("Library").join("Caches");
    #[cfg(not(target_os = "macos"))]
    let fallback = home.join(".cache");
    let mut cmd = fixture.command();
    cmd.arg("index")
        .arg(&fixture.repo)
        .env("LOCALAPPDATA", &local)
        .env("XDG_CACHE_HOME", &xdg)
        .env("HOME", &home);
    for (key, expected) in [
        (None, fixture.base.join("cache")),
        (Some("REPO_RADAR_CACHE_DIR"), local.join("repo-radar")),
        (Some("LOCALAPPDATA"), xdg.join("repo-radar")),
        (Some("XDG_CACHE_HOME"), fallback.join("repo-radar")),
    ] {
        if let Some(key) = key {
            cmd.env(key, "");
        }
        let output = cmd.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(expected.join("indexes").is_dir(), "{expected:?}");
    }
    let output = cmd.env("HOME", "").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("REPO_RADAR_CACHE_DIR"));
}

#[test]
fn incremental_fts_and_filters() {
    let fixture = Fixture::new();
    fixture.file(".gitignore", "ignoreme.txt\n");
    fixture.file("ignoreme.txt", "звёздами star");
    fixture.file("node_modules/skip.js", "звёздами star");
    for name in ["lib.so", "lib.dylib", "lib.a", "lib.DLL", "lib.obj"] {
        fixture.file(name, "звёздами star");
    }
    fixture.file(
        "docs/payments.md",
        "# Payments\nОплата звёздами Telegram Stars.\n",
    );
    fixture.file("tests/test_payments.py", "charge = 'звёзд stars'\n");
    fixture.file("lib/pay.py", "def charge():\n    return 'звезд stars'\n");
    assert_eq!(fixture.run("index", &[], 0)["updated"], 4);
    assert_eq!(fixture.run("index", &[], 0)["updated"], 0);
    let result = fixture.run("search", &["звёзд", "--exclude-layer", "tests"], 0);
    assert_eq!(result["hits"].as_array().unwrap().len(), 2);
    let docs = fixture.run(
        "search",
        &["star", "--layer", "docs", "--glob", "docs/**"],
        0,
    );
    assert_eq!(docs["hits"][0]["path"], "docs/payments.md");
    assert_eq!(docs["hits"].as_array().unwrap().len(), 1);
    fixture.file("docs/payments.md", "# Payments\nCard checkout only.\n");
    fs::remove_file(fixture.repo.join("lib/pay.py")).unwrap();
    let current = fixture.run("search", &["звездами"], 0);
    assert_eq!(current["updated"], 2);
    assert_eq!(current["hits"].as_array().unwrap().len(), 1);
    assert_eq!(current["hits"][0]["path"], "tests/test_payments.py");
    assert_eq!(fixture.run("index", &[], 0)["files"], 3);
    let db_dir = fixture.base.join("cache").join("indexes");
    let db_file = fs::read_dir(db_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("index.sqlite");
    let db = rusqlite::Connection::open(db_file).unwrap();
    let stale: i64 = db
        .query_row(
            "SELECT count(*) FROM chunks WHERE path='lib/pay.py'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stale, 0);
}

#[test]
fn sweep_is_exhaustive_and_tombstones_honor_allow_paths() {
    let fixture = Fixture::new();
    let lines = (1..=100)
        .map(|n| format!("line {n} оплачено звёздами"))
        .collect::<Vec<_>>()
        .join("\n");
    fixture.file("docs/archive/notes.md", &lines);
    fixture.file("app.py", "def checkout():\n    sendInvoice('XTR')\n");
    fixture.file("tests/test_app.py", "sendInvoice('XTR')\n");
    fixture.file(
        ".repo-radar-tombstones.toml",
        r#"
[[tombstone]]
id = "removed"
reason = "Removed billing"
patterns = ['звезд', 'sendInvoice', '\bXTR\b']
allow_paths = ["docs/archive/**"]
ignore_layers = ["tests"]
"#,
    );
    let sweep = fixture.run(
        "sweep",
        &[
            "--topic",
            "Telegram billing",
            "--terms",
            "звезд,re:send[Ii]nvoice,xtr",
            "--exclude-layer",
            "tests,config",
            "--limit",
            "1",
        ],
        0,
    );
    assert_eq!(sweep["layers"]["docs"].as_array().unwrap().len(), 100);
    assert_eq!(sweep["layers"]["code"][0]["line"], 2);
    let result = fixture.run("check", &[], 1);
    assert_eq!(result["violations"].as_array().unwrap().len(), 1);
    assert_eq!(result["violations"][0]["path"], "app.py");
    assert_eq!(result["violations"][0]["reason"], "Removed billing");
    let output = fixture
        .command()
        .arg("check")
        .arg(&fixture.repo)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Reason: Removed billing"));
    fs::remove_file(fixture.repo.join("app.py")).unwrap();
    assert_eq!(fixture.run("check", &[], 0)["violations"], json!([]));
}

fn read_json(reader: &mut impl BufRead) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or_else(|err| panic!("{err}: {line:?}"))
}

#[test]
fn mcp_handshake_search_and_content_length_ping() {
    let fixture = Fixture::new();
    fixture.file(
        "docs/main.md",
        "# Billing\nОплата звёздами Telegram Stars.\n",
    );
    let mut child = fixture
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).unwrap();
    assert_eq!(
        read_json(&mut output)["result"]["protocolVersion"],
        "2025-11-25"
    );
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})
    )
    .unwrap();
    let listed = read_json(&mut output);
    assert_eq!(listed["id"], 2);
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 4);
    for (name, read_only) in [
        ("radar_search", true),
        ("radar_sweep", true),
        ("radar_check_tombstones", true),
        ("radar_index_status", false),
    ] {
        let tool = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap();
        assert_eq!(
            tool["annotations"],
            json!({
                "readOnlyHint": read_only,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            })
        );
    }
    for (id, name, args) in [
        (3, "radar_index_status", json!({"repo":fixture.repo})),
        (
            4,
            "radar_search",
            json!({"repo":fixture.repo,"query":"звезд","mode":"lexical"}),
        ),
    ] {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":args}})
        )
        .unwrap();
        let response = read_json(&mut output);
        assert_eq!(response["id"], id);
        assert_ne!(response["result"]["isError"], true, "{response}");
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        if id == 3 {
            assert_eq!(serde_json::from_str::<Value>(text).unwrap()["chunks"], 1);
        } else {
            assert!(text.contains("docs/main.md:1-2 [docs|lex|"), "{text}");
        }
    }
    let ping = r#"{"jsonrpc":"2.0","id":"framed","method":"ping"}"#;
    write!(input, "Content-Length: {}\r\n\r\n{ping}", ping.len()).unwrap();
    let mut header = String::new();
    output.read_line(&mut header).unwrap();
    let size = header
        .strip_prefix("Content-Length: ")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert_eq!(line, "\r\n");
    let mut body = vec![0; size];
    output.read_exact(&mut body).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["id"],
        "framed"
    );
    drop(input);
    let completed = child.wait_with_output().unwrap();
    assert!(
        completed.status.success(),
        "{}",
        String::from_utf8_lossy(&completed.stderr)
    );
    assert!(completed.stderr.is_empty());
    assert_eq!(output.read(&mut [0; 1]).unwrap(), 0);
}
