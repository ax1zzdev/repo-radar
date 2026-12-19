use crate::{
    index::{Embedder, Filter, Index, IndexedChunk},
    text::{normalize, stem, tokens},
};
use anyhow::{Result, bail};
use clap::ValueEnum;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    fmt::Write as _,
    path::Path,
    time::Instant,
};

#[derive(Clone, Copy, Default, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Hybrid,
    Semantic,
    Lexical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tag {
    Both,
    Lex,
    Sem,
}

impl Tag {
    pub fn name(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Lex => "lex",
            Self::Sem => "sem",
        }
    }
}

pub struct SearchOptions {
    pub filter: Filter,
    pub mode: Mode,
    pub limit: usize,
    pub context: usize,
    pub full: bool,
}

#[derive(Serialize)]
pub struct SearchResult {
    pub mode: Mode,
    pub hits: Vec<Hit>,
    pub chunks: usize,
    pub updated: usize,
    pub elapsed_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Serialize)]
pub struct Hit {
    #[serde(flatten)]
    pub chunk: IndexedChunk,
    pub tag: Tag,
    pub score: f32,
    pub preview: Vec<String>,
}

pub fn query_words(query: &str) -> Vec<String> {
    let words = tokens(query);
    let useful: Vec<_> = words
        .iter()
        .filter(|word| {
            !matches!(
                word.as_str(),
                "the"
                    | "a"
                    | "an"
                    | "of"
                    | "in"
                    | "and"
                    | "or"
                    | "to"
                    | "for"
                    | "is"
                    | "how"
                    | "в"
                    | "с"
                    | "и"
                    | "на"
                    | "для"
                    | "как"
                    | "по"
                    | "из"
                    | "о"
                    | "ли"
                    | "это"
            )
        })
        .cloned()
        .collect();
    if useful.is_empty() { words } else { useful }
}

fn fts_query(query: &str) -> String {
    let mut clauses = BTreeSet::new();
    for word in query_words(query).into_iter().take(32) {
        clauses.insert(format!("\"{word}\""));
        if word.chars().count() >= 4 {
            clauses.insert(format!("{{symbol path content}} : \"{word}\"*"));
        }
        clauses.insert(format!("norm_tokens : \"{}\"", stem(&word)));
    }
    clauses.into_iter().collect::<Vec<_>>().join(" OR ")
}

pub fn lexical(index: &Index, query: &str, filter: &Filter, cap: usize) -> Result<Vec<i64>> {
    let query = fts_query(query);
    if query.is_empty() || cap == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = index.db.prepare_cached(
        "SELECT c.id, c.path, c.layer FROM chunks_fts JOIN chunks c ON c.id=chunks_fts.rowid
         WHERE chunks_fts MATCH ?1 AND rank MATCH 'bm25(6.0, 3.0, 1.0, 0.45)'
         ORDER BY rank, c.id",
    )?;
    let mut rows = stmt.query([query])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        if filter.matches(row.get_ref(1)?.as_str()?, row.get_ref(2)?.as_str()?) {
            ids.push(row.get(0)?);
            if ids.len() == cap {
                break;
            }
        }
    }
    Ok(ids)
}

pub fn dense(
    index: &Index,
    query: &str,
    filter: &Filter,
    embedder: &mut Embedder,
) -> Result<std::result::Result<Vec<(i64, f32)>, String>> {
    let mut stmt = index.db.prepare_cached(
        "SELECT id,path,layer,vec_f32_blob FROM chunks
        WHERE vec_f32_blob IS NOT NULL",
    )?;
    let mut rows = stmt.query([])?;
    let mut vectors: Vec<(i64, Vec<u8>)> = Vec::new();
    while let Some(row) = rows.next()? {
        if filter.matches(row.get_ref(1)?.as_str()?, row.get_ref(2)?.as_str()?) {
            vectors.push((row.get(0)?, row.get(3)?));
        }
    }
    if vectors.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let query = match embedder.embed(&[format!("query: {query}")]) {
        Ok(mut vectors) => vectors.remove(0),
        Err(err) => {
            return Ok(Err(format!(
                "lexical-only ({})",
                err.to_string().lines().next().unwrap_or_default()
            )));
        }
    };
    let mut scores: Vec<_> = vectors
        .into_par_iter()
        .filter(|(_, blob)| blob.len() == query.len() * 4)
        .map(|(id, blob)| {
            let score = blob
                .as_chunks::<4>()
                .0
                .iter()
                .zip(&query)
                .map(|(bytes, &weight)| f32::from_le_bytes(*bytes) * weight)
                .sum::<f32>();
            (id, score.clamp(-1.0, 1.0))
        })
        .collect();
    scores.par_sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(Ok(scores))
}

fn rrf(lexical: &[i64], semantic: &[i64]) -> Vec<(i64, Tag, f32)> {
    let mut scores = HashMap::<_, (Tag, f32)>::new();
    for (i, &id) in lexical.iter().enumerate() {
        scores.insert(id, (Tag::Lex, 1.0 / (61 + i) as f32));
    }
    for (i, &id) in semantic.iter().enumerate() {
        let score = 1.0 / (61 + i) as f32;
        scores
            .entry(id)
            .and_modify(|value| *value = (Tag::Both, value.1 + score))
            .or_insert((Tag::Sem, score));
    }
    let mut result: Vec<_> = scores
        .into_iter()
        .map(|(id, (tag, score))| (id, tag, score))
        .collect();
    result.sort_unstable_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
    result
}

pub fn search(
    repo: &Path,
    query: &str,
    opts: SearchOptions,
    embedder: &mut Embedder,
) -> Result<SearchResult> {
    if query.trim().is_empty() {
        bail!("query must not be empty")
    }
    let start = Instant::now();
    let mut index = Index::open(repo)?;
    let semantic = !matches!(opts.mode, Mode::Lexical);
    let sync = index.sync(embedder, semantic, false)?;
    let _snapshot = index.db.unchecked_transaction()?;
    let mut mode = opts.mode;
    let mut note = sync.note;
    let limit = opts.limit.min(50);
    let candidates = (limit * 2).max(24);
    let dense_ids = if semantic && note.is_none() && limit > 0 {
        match dense(&index, query, &opts.filter, embedder)? {
            Ok(scores) => scores
                .into_iter()
                .take(candidates)
                .map(|(id, _)| id)
                .collect(),
            Err(error) => {
                note = Some(error);
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    if note.is_some() {
        mode = Mode::Lexical
    }
    let lexical_ids = if !matches!(mode, Mode::Semantic) {
        lexical(&index, query, &opts.filter, candidates)?
    } else {
        Vec::new()
    };
    let words = query_words(query);
    let hits = rrf(&lexical_ids, &dense_ids)
        .into_iter()
        .take(limit)
        .map(|(id, tag, score)| {
            let chunk = index.chunk(id)?;
            let preview = if opts.full {
                chunk.content.lines().map(str::to_owned).collect()
            } else {
                preview(&chunk.content, &words, opts.context.clamp(1, 4))
            };
            Ok(Hit {
                chunk,
                tag,
                score,
                preview,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let chunks = index
        .db
        .query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))?;
    Ok(SearchResult {
        mode,
        hits,
        chunks,
        updated: sync.updated,
        elapsed_ms: start.elapsed().as_millis(),
        note,
    })
}

pub fn anchor(content: &str, words: &[String]) -> usize {
    let word_stems: Vec<_> = words.iter().map(|word| stem(word)).collect();
    let mut best = (0, 0);
    for (i, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let lower = normalize(line);
        let score = 1 + words
            .iter()
            .filter(|word| lower.contains(word.as_str()))
            .count()
            * 4;
        let score = if score == 1 && !words.is_empty() {
            score
                + tokens(line)
                    .iter()
                    .filter(|word| word_stems.contains(&stem(word)))
                    .count()
                    .min(3)
        } else {
            score
        };
        if score > best.1 {
            best = (i, score)
        }
    }
    best.0
}

pub fn compact(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = text.char_indices().nth(max) {
        format!("{}…", &text[..end])
    } else {
        text
    }
}

fn preview(content: &str, words: &[String], count: usize) -> Vec<String> {
    let start = anchor(content, words);
    let lines: Vec<_> = content
        .lines()
        .skip(start)
        .filter(|line| !line.trim().is_empty())
        .take(count)
        .collect();
    let budget = 80 * count / lines.len().max(1);
    lines
        .into_iter()
        .map(|line| compact(line, budget))
        .collect()
}

impl SearchResult {
    pub fn text(&self) -> String {
        let mode = match self.mode {
            Mode::Hybrid => "hybrid",
            Mode::Semantic => "semantic",
            Mode::Lexical => "lexical",
        };
        let mut out = format!(
            "[repo-radar] {} hits ({mode} · {} chunks · {} updated · {}ms)\n",
            self.hits.len(),
            self.chunks,
            self.updated,
            self.elapsed_ms
        );
        if let Some(note) = &self.note {
            let _ = writeln!(out, "{}", compact(note, 180));
        }
        for (i, hit) in self.hits.iter().enumerate() {
            let chunk = &hit.chunk;
            let symbol = compact(&chunk.symbol, 90);
            let _ = writeln!(
                out,
                "{}. {}:{}-{} [{}|{}|{:.3}]{}{}",
                i + 1,
                chunk.path,
                chunk.start,
                chunk.end,
                chunk.layer,
                hit.tag.name(),
                hit.score,
                if symbol.is_empty() { "" } else { " " },
                symbol
            );
            for line in &hit.preview {
                let _ = writeln!(out, "   {line}");
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fusion_rewards_agreement() {
        let rows = rrf(&[1, 2], &[3, 2]);
        assert_eq!(rows[0].0, 2);
        assert_eq!(rows[0].1, Tag::Both);
        assert_eq!(rows[0].2, 2.0 / 62.0);
        assert_eq!(rows[1].1, Tag::Lex);
        assert_eq!(rows[2].1, Tag::Sem);
    }
}
