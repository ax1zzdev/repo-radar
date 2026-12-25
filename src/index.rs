use crate::text::{self, LAYERS, MAX_BYTES};
use anyhow::{Context, Result, bail};
use fastembed::{EmbeddingModel, TextEmbedding, TextInitOptions};
use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use rayon::prelude::*;
use rusqlite::{Connection, TransactionBehavior, params};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};

#[derive(Default)]
pub struct Filter {
    include: Vec<String>,
    exclude: Vec<String>,
    glob: Option<GlobMatcher>,
}

pub fn compile_glob(glob: &str) -> Result<GlobMatcher> {
    Ok(GlobBuilder::new(glob)
        .literal_separator(true)
        .build()?
        .compile_matcher())
}

impl Filter {
    pub fn new(include: Vec<String>, exclude: Vec<String>, glob: Option<&str>) -> Result<Self> {
        for layer in include.iter().chain(&exclude) {
            if !LAYERS.contains(&layer.as_str()) {
                bail!("unknown layer {layer}");
            }
        }
        Ok(Self {
            include,
            exclude,
            glob: glob.map(compile_glob).transpose()?,
        })
    }

    pub fn matches(&self, path: &str, layer: &str) -> bool {
        (self.include.is_empty() || self.include.iter().any(|name| name == layer))
            && !self.exclude.iter().any(|name| name == layer)
            && self.glob.as_ref().is_none_or(|glob| glob.is_match(path))
    }
}

pub fn cache_root() -> Result<PathBuf> {
    let directory = |key: &str| env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(path) = directory("REPO_RADAR_CACHE_DIR") {
        return Ok(path);
    }
    let base = directory("LOCALAPPDATA")
        .or_else(|| directory("XDG_CACHE_HOME"))
        .or_else(|| {
            let home = directory("HOME")?;
            #[cfg(target_os = "macos")]
            let cache = home.join("Library").join("Caches");
            #[cfg(not(target_os = "macos"))]
            let cache = home.join(".cache");
            Some(cache)
        })
        .context("no user cache directory found; set REPO_RADAR_CACHE_DIR")?;
    Ok(base.join("repo-radar"))
}

#[derive(Default)]
pub struct Embedder {
    model: Option<TextEmbedding>,
    retry: Option<Instant>,
}

impl Embedder {
    pub fn embed(&mut self, input: &[String]) -> Result<Vec<Vec<f32>>> {
        if self.retry.is_some_and(|until| Instant::now() < until) {
            bail!("model unavailable (retry pending)");
        }
        let result = self.run(input);
        if result.is_err() {
            self.retry = Some(Instant::now() + Duration::from_secs(60));
        }
        result
    }

    fn run(&mut self, input: &[String]) -> Result<Vec<Vec<f32>>> {
        if self.model.is_none() {
            let dir = cache_root()?.join("models");
            fs::create_dir_all(&dir)?;
            let threads = std::thread::available_parallelism()
                .map(|n| n.get().clamp(2, 8))
                .unwrap_or(4);
            let model = TextEmbedding::try_new(
                TextInitOptions::new(EmbeddingModel::MultilingualE5Small)
                    .with_cache_dir(dir)
                    .with_show_download_progress(false)
                    .with_intra_threads(threads)
                    .with_max_length(160),
            )
            .map_err(|error| anyhow::anyhow!("MultilingualE5Small: {error}"))?;
            self.model = Some(model);
        }
        let mut vectors = self
            .model
            .as_mut()
            .unwrap()
            .embed(input, Some(64))
            .map_err(|error| anyhow::anyhow!("embedding failed: {error}"))?;
        for vector in &mut vectors {
            let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
            if !norm.is_finite() || norm == 0.0 || vector.len() != 384 {
                bail!("invalid embedding returned");
            }
            vector.iter_mut().for_each(|value| *value /= norm);
        }
        Ok(vectors)
    }
}

pub struct Index {
    pub db: Connection,
    pub root: PathBuf,
    file: PathBuf,
}

#[derive(Serialize)]
pub struct Status {
    pub files: usize,
    pub chunks: usize,
    pub vectors: usize,
    pub updated: usize,
    pub cache_bytes: u64,
    pub model: String,
    pub elapsed_ms: u128,
}

pub struct Sync {
    pub updated: usize,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IndexedChunk {
    #[serde(skip)]
    pub id: i64,
    pub path: String,
    pub start: usize,
    pub end: usize,
    pub layer: String,
    pub symbol: String,
    pub heading: String,
    #[serde(skip)]
    pub content: String,
}

const CHUNK_COLUMNS: &str = "id,path,start_line,end_line,layer,symbol,heading,content";
const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS files(
        path TEXT PRIMARY KEY, mtime INTEGER NOT NULL, size INTEGER NOT NULL, blake3 BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS chunks(
        id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path),
        start_line INTEGER NOT NULL, end_line INTEGER NOT NULL, layer TEXT NOT NULL,
        symbol TEXT NOT NULL, heading TEXT NOT NULL, content TEXT NOT NULL,
        content_hash BLOB NOT NULL, vec_f32_blob BLOB
    );
    CREATE INDEX IF NOT EXISTS chunk_path ON chunks(path);
    CREATE INDEX IF NOT EXISTS missing_vectors ON chunks(id) WHERE vec_f32_blob IS NULL;
    CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
        symbol, path, content, norm_tokens, tokenize='unicode61'
    );
";

struct FileState {
    mtime: i64,
    size: u64,
    hash: Vec<u8>,
}

enum Delta {
    Unchanged,
    Metadata,
    Replaced(Vec<text::Chunk>),
    Removed,
}

struct FileUpdate {
    path: String,
    state: FileState,
    delta: Delta,
}

impl Index {
    pub fn open(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("open repository {}", root.display()))?;
        if !root.is_dir() {
            bail!("repository must be a directory");
        }
        let identity = root.as_os_str().as_encoded_bytes();
        let key = blake3::hash(identity).to_hex().to_string();
        let cache = std::path::absolute(cache_root()?)?;
        let mut existing = cache.as_path();
        let mut suffix = Vec::new();
        while !existing.exists() {
            suffix.push(existing.file_name().context("invalid cache directory")?);
            existing = existing.parent().context("invalid cache directory")?;
        }
        let resolved = existing
            .canonicalize()?
            .join(suffix.into_iter().rev().collect::<PathBuf>());
        if resolved.starts_with(&root) {
            bail!("the cache directory must be outside the repository");
        }
        let directory = resolved.join("indexes").join(key);
        fs::create_dir_all(&directory)?;
        let file = directory.join("index.sqlite");
        let db = Connection::open(&file)?;
        db.busy_timeout(Duration::from_secs(120))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;",
        )?;
        db.execute_batch(SCHEMA)?;
        Ok(Self { db, root, file })
    }

    pub fn sync(&mut self, embedder: &mut Embedder, semantic: bool, rebuild: bool) -> Result<Sync> {
        // Serialize snapshots with other writers, including independently launched CLI processes.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if rebuild {
            tx.execute_batch("DELETE FROM chunks_fts; DELETE FROM chunks; DELETE FROM files;")?;
        }
        let previous = {
            let mut stmt = tx.prepare("SELECT path,mtime,size,blake3 FROM files")?;
            stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    FileState {
                        mtime: row.get(1)?,
                        size: row.get(2)?,
                        hash: row.get(3)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<HashMap<String, FileState>>>()?
        };

        let mut entries = Vec::new();
        for entry in WalkBuilder::new(&self.root)
            .hidden(false)
            .require_git(false)
            .max_filesize(Some(MAX_BYTES))
            .filter_entry(|entry| {
                entry.depth() == 0
                    || !text::excluded(
                        &entry.file_name().to_string_lossy(),
                        entry.file_type().is_some_and(|kind| kind.is_dir()),
                    )
            })
            .build()
        {
            match entry {
                Ok(entry) if entry.file_type().is_some_and(|kind| kind.is_file()) => {
                    entries.push(entry)
                }
                Ok(_) => {}
                Err(err) => return Err(err).context("walk repository"),
            }
        }
        let changes = entries
            .into_par_iter()
            .map(|entry| {
                let path = relative(&self.root, entry.path());
                inspect(&entry, path.clone(), previous.get(&path))
            })
            .collect::<Result<Vec<_>>>()?;

        let mut seen = HashSet::new();
        let mut updated = 0;
        {
            let mut remove_fts = tx.prepare_cached(
                "DELETE FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE path=?1)",
            )?;
            let mut remove_chunks = tx.prepare_cached("DELETE FROM chunks WHERE path=?1")?;
            let mut remove_file = tx.prepare_cached("DELETE FROM files WHERE path=?1")?;
            let mut save_file = tx.prepare_cached("INSERT INTO files VALUES(?1,?2,?3,?4)
                ON CONFLICT(path) DO UPDATE SET mtime=excluded.mtime,size=excluded.size,blake3=excluded.blake3")?;
            let mut save_chunk = tx.prepare_cached(
                "INSERT INTO chunks
                (path,start_line,end_line,layer,symbol,heading,content,content_hash,vec_f32_blob)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            )?;
            let mut save_fts = tx.prepare_cached(
                "INSERT INTO chunks_fts(rowid,symbol,path,content,norm_tokens)
                VALUES(?1,?2,?3,?4,?5)",
            )?;
            let mut old_vectors = tx.prepare_cached(
                "SELECT content_hash,vec_f32_blob FROM chunks
                WHERE path=?1 AND vec_f32_blob IS NOT NULL",
            )?;

            for change in &changes {
                let FileUpdate { path, state, delta } = change;
                if matches!(delta, Delta::Removed) {
                    continue;
                }
                seen.insert(path.as_str());
                if matches!(delta, Delta::Unchanged) {
                    continue;
                }
                save_file.execute(params![path, state.mtime, state.size, state.hash])?;
                if let Delta::Replaced(chunks) = delta {
                    updated += 1;
                    let vectors = old_vectors
                        .query_map([path], |row| Ok((row.get(0)?, row.get(1)?)))?
                        .collect::<rusqlite::Result<HashMap<Vec<u8>, Vec<u8>>>>()?;
                    remove_fts.execute([path])?;
                    remove_chunks.execute([path])?;
                    let layer = text::layer(path);
                    for chunk in chunks {
                        let passage = passage(path, &chunk.symbol, &chunk.content);
                        let hash = blake3::hash(passage.as_bytes());
                        let old_vector = vectors.get(hash.as_bytes().as_slice());
                        save_chunk.execute(params![
                            path,
                            chunk.start,
                            chunk.end,
                            layer,
                            chunk.symbol,
                            chunk.heading,
                            chunk.content,
                            hash.as_bytes().as_slice(),
                            old_vector
                        ])?;
                        save_fts.execute(params![
                            tx.last_insert_rowid(),
                            text::normalize(&chunk.symbol),
                            text::normalize(path),
                            text::normalize(&chunk.content),
                            text::index_tokens(&[path, &chunk.symbol, &chunk.content])
                        ])?;
                    }
                }
            }
            for path in previous.keys().filter(|path| !seen.contains(path.as_str())) {
                remove_fts.execute([path])?;
                remove_chunks.execute([path])?;
                remove_file.execute([path])?;
                updated += 1;
            }
        }
        tx.commit()?;
        let note = if semantic {
            self::fill_vectors(&mut self.db, embedder)?
        } else {
            None
        };
        Ok(Sync { updated, note })
    }

    pub fn status(&self, sync: &Sync, semantic: bool, elapsed: Duration) -> Result<Status> {
        let (files, chunks, vectors) = self.db.query_row(
            "SELECT (SELECT count(*) FROM files),count(*),count(vec_f32_blob) FROM chunks",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let cache_bytes = [
            self.file.clone(),
            self.file.with_extension("sqlite-wal"),
            self.file.with_extension("sqlite-shm"),
        ]
        .iter()
        .filter_map(|path| path.metadata().ok().map(|m| m.len()))
        .sum();
        let model = match (&sync.note, semantic, chunks == vectors && chunks > 0) {
            (Some(note), _, _) => note.clone(),
            (None, true, true) => "MultilingualE5Small".into(),
            (None, false, _) => "lexical-only".into(),
            _ => "no embeddings yet".into(),
        };
        Ok(Status {
            files,
            chunks,
            vectors,
            updated: sync.updated,
            cache_bytes,
            model,
            elapsed_ms: elapsed.as_millis(),
        })
    }

    pub fn chunk(&self, id: i64) -> Result<IndexedChunk> {
        Ok(self
            .db
            .prepare_cached(&format!("SELECT {CHUNK_COLUMNS} FROM chunks WHERE id=?1"))?
            .query_row([id], read_chunk)?)
    }

    pub fn for_chunks(&self, filter: &Filter, mut visit: impl FnMut(IndexedChunk)) -> Result<()> {
        let mut stmt = self.db.prepare(&format!(
            "SELECT {CHUNK_COLUMNS} FROM chunks ORDER BY path,start_line"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if filter.matches(
                row.get_ref(1)?
                    .as_str()
                    .map_err(|_| rusqlite::Error::InvalidQuery)?,
                row.get_ref(4)?.as_str()?,
            ) {
                visit(read_chunk(row)?);
            }
        }
        Ok(())
    }
}

fn read_chunk(row: &rusqlite::Row<'_>) -> rusqlite::Result<IndexedChunk> {
    Ok(IndexedChunk {
        id: row.get(0)?,
        path: row.get(1)?,
        start: row.get(2)?,
        end: row.get(3)?,
        layer: row.get(4)?,
        symbol: row.get(5)?,
        heading: row.get(6)?,
        content: row.get(7)?,
    })
}

pub fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn inspect(
    entry: &ignore::DirEntry,
    relative: String,
    previous: Option<&FileState>,
) -> Result<FileUpdate> {
    let path = entry.path();
    let mut state = FileState {
        mtime: 0,
        size: 0,
        hash: Vec::new(),
    };
    let read = (|| -> std::io::Result<Delta> {
        let metadata = entry.metadata().or_else(|_| path.metadata())?;
        state.mtime = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos() as i64);
        state.size = metadata.len();
        if state.size > MAX_BYTES {
            return Ok(Delta::Removed);
        }
        if previous.is_some_and(|old| old.mtime == state.mtime && old.size == state.size) {
            return Ok(Delta::Unchanged);
        }
        let mut bytes = Vec::with_capacity(state.size as usize);
        fs::File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES
            || bytes.iter().any(|&b| b < 0x09 || (0x0e..0x20).contains(&b))
        {
            return Ok(Delta::Removed);
        }
        let Ok(content) = std::str::from_utf8(&bytes) else {
            return Ok(Delta::Removed);
        };
        state.hash = blake3::hash(&bytes).as_bytes().to_vec();
        if previous.is_some_and(|old| old.hash == state.hash) {
            return Ok(Delta::Metadata);
        }
        Ok(Delta::Replaced(text::chunks(&relative, content)))
    })();
    let delta = match read {
        Ok(delta) => delta,
        Err(err) if err.kind() == ErrorKind::NotFound => Delta::Removed,
        Err(err) => return Err(err).with_context(|| format!("read {relative}")),
    };
    Ok(FileUpdate {
        path: relative,
        state,
        delta,
    })
}

fn passage(path: &str, symbol: &str, content: &str) -> String {
    format!("passage: {path} {symbol}\n{content}")
}

fn fill_vectors(db: &mut Connection, embedder: &mut Embedder) -> Result<Option<String>> {
    loop {
        let pending = {
            let mut select = db.prepare_cached(
                "SELECT id,path,symbol,content FROM chunks
                WHERE vec_f32_blob IS NULL ORDER BY id LIMIT 64",
            )?;
            select
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        passage(
                            row.get_ref(1)?
                                .as_str()
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            row.get_ref(2)?
                                .as_str()
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            row.get_ref(3)?
                                .as_str()
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                        ),
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if pending.is_empty() {
            return Ok(None);
        }
        let (ids, input): (Vec<_>, Vec<_>) = pending.into_iter().unzip();
        let vectors = match embedder.embed(&input) {
            Ok(vectors) => vectors,
            Err(error) => {
                return Ok(Some(format!(
                    "lexical-only ({})",
                    error.to_string().lines().next().unwrap_or_default()
                )));
            }
        };
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut save = tx.prepare_cached("UPDATE chunks SET vec_f32_blob=?1 WHERE id=?2")?;
            for (id, vector) in ids.into_iter().zip(vectors) {
                let bytes: Vec<_> = vector.into_iter().flat_map(f32::to_le_bytes).collect();
                save.execute(params![bytes, id])?;
            }
        }
        tx.commit()?;
    }
}
