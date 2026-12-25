use crate::{
    index::{Embedder, Filter, Index, IndexedChunk, compile_glob, relative},
    search::{Tag, anchor, compact, dense, lexical, query_words},
    text::LAYERS,
};
use anyhow::{Context, Result, bail};
use globset::GlobMatcher;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write as _,
    fs,
    path::Path,
    time::Instant,
};

fn pattern(value: &str, regex_default: bool) -> Result<Regex> {
    let (is_regex, value) = if let Some(value) = value.strip_prefix("re:") {
        (true, value)
    } else if let Some(value) = value.strip_prefix("lit:") {
        (false, value)
    } else {
        (regex_default, value)
    };
    if value.is_empty() {
        bail!("empty pattern")
    }
    let fold = |text: &str| text.replace('ё', "е").replace('Ё', "Е");
    let source = if is_regex {
        value.to_owned()
    } else if value.len() <= 3 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        format!(r"(?:^|[^a-z0-9]){}(?:$|[^a-z0-9])", regex::escape(value))
    } else {
        regex::escape(value)
    };
    RegexBuilder::new(&fold(&source))
        .case_insensitive(true)
        .build()
        .with_context(|| format!("invalid pattern {value:?}"))
}

fn fold_yo(line: &str) -> std::borrow::Cow<'_, str> {
    if line.contains(['ё', 'Ё']) {
        line.replace('ё', "е").replace('Ё', "Е").into()
    } else {
        line.into()
    }
}

#[derive(Serialize)]
pub struct Location {
    pub path: String,
    pub line: usize,
    pub snippet: String,
    pub tag: Tag,
}

impl Location {
    fn new(chunk: &IndexedChunk, offset: usize, line: &str, tag: Tag) -> Self {
        Self {
            path: chunk.path.clone(),
            line: chunk.start + offset,
            snippet: compact(line, 160),
            tag,
        }
    }
}

#[derive(Serialize)]
pub struct Sweep {
    pub layers: BTreeMap<String, Vec<Location>>,
    pub elapsed_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

pub fn sweep(
    repo: &Path,
    topic: &str,
    terms: &[String],
    filter: Filter,
    limit: usize,
    semantic: bool,
    embedder: &mut Embedder,
) -> Result<Sweep> {
    if topic.trim().is_empty() {
        bail!("topic must not be empty")
    }
    let patterns = terms
        .iter()
        .map(|term| pattern(term, false))
        .collect::<Result<Vec<_>>>()?;
    let start = Instant::now();
    let mut index = Index::open(repo)?;
    let mut note = index.sync(embedder, semantic, false)?.note;
    let _snapshot = index.db.unchecked_transaction()?;
    let dense = if semantic && note.is_none() && limit > 0 {
        match dense(&index, topic, &filter, embedder)? {
            Ok(scores) => scores
                .into_iter()
                .filter(|&(_, score)| score >= 0.78)
                .take(limit.min(50))
                .collect(),
            Err(error) => {
                note = Some(error);
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    let candidates: BTreeSet<_> = dense.iter().map(|&(id, _)| id).collect();
    let mut confirmed = BTreeSet::new();
    let mut locations = BTreeMap::<(String, String, usize), Location>::new();
    if !patterns.is_empty() {
        index.for_chunks(&filter, |chunk| {
            for (offset, line) in chunk.content.lines().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let folded = fold_yo(line);
                if patterns.iter().any(|regex| regex.is_match(&folded)) {
                    let key = (
                        chunk.layer.clone(),
                        chunk.path.clone(),
                        chunk.start + offset,
                    );
                    let hit = locations
                        .entry(key)
                        .or_insert_with(|| Location::new(&chunk, offset, line, Tag::Lex));
                    if candidates.contains(&chunk.id) {
                        hit.tag = Tag::Both;
                        confirmed.insert(chunk.id);
                    }
                }
            }
        })?;
    }

    let words = query_words(topic);
    let topic_lexical = if patterns.is_empty() && (!semantic || note.is_some()) {
        lexical(&index, topic, &filter, limit.min(50))?
    } else {
        Vec::new()
    };
    let ranked = dense
        .into_iter()
        .map(|(id, _)| (id, Tag::Sem))
        .chain(topic_lexical.into_iter().map(|id| (id, Tag::Lex)));
    for (id, tag) in ranked {
        if confirmed.contains(&id) {
            continue;
        }
        let chunk = index.chunk(id)?;
        let offset = anchor(&chunk.content, &words);
        let line = chunk.content.lines().nth(offset).unwrap_or_default();
        let key = (
            chunk.layer.clone(),
            chunk.path.clone(),
            chunk.start + offset,
        );
        locations
            .entry(key)
            .and_modify(|hit| {
                if hit.tag == Tag::Lex {
                    hit.tag = Tag::Both
                }
            })
            .or_insert_with(|| Location::new(&chunk, offset, line, tag));
    }
    let mut layers = BTreeMap::<_, Vec<_>>::new();
    for ((layer, _, _), hit) in locations {
        layers.entry(layer).or_default().push(hit);
    }
    Ok(Sweep {
        layers,
        elapsed_ms: start.elapsed().as_millis(),
        note,
    })
}

impl Sweep {
    pub fn text(&self) -> String {
        let total: usize = self.layers.values().map(Vec::len).sum();
        let mut out = format!("[repo-radar] {total} hits ({}ms)\n", self.elapsed_ms);
        if let Some(note) = &self.note {
            let _ = writeln!(out, "{}", compact(note, 180));
        }
        for layer in LAYERS {
            if let Some(hits) = self.layers.get(*layer) {
                let _ = writeln!(out, "{layer} [{}]", hits.len());
                for hit in hits {
                    let _ = writeln!(
                        out,
                        "  {}:{} [{}] {}",
                        hit.path,
                        hit.line,
                        hit.tag.name(),
                        hit.snippet
                    );
                }
            }
        }
        out
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default, rename = "tombstone")]
    rules: Vec<Tombstone>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tombstone {
    id: String,
    reason: String,
    #[serde(default)]
    patterns: Vec<String>,
    semantic_query: Option<String>,
    semantic_threshold: Option<f32>,
    #[serde(default)]
    allow_paths: Vec<String>,
    #[serde(default)]
    ignore_layers: Vec<String>,
}

struct Rule {
    filter: Filter,
    allow: Vec<GlobMatcher>,
    patterns: Vec<Regex>,
    config: Tombstone,
}

impl Rule {
    fn compile(config: Tombstone) -> Result<Self> {
        if config.id.trim().is_empty() || config.reason.trim().is_empty() {
            bail!("tombstones require a nonempty id and reason");
        }
        if config
            .semantic_query
            .as_ref()
            .is_some_and(|query| query.trim().is_empty())
            || (config.patterns.is_empty() && config.semantic_query.is_none())
        {
            bail!(
                "tombstone {} requires nonempty patterns or semantic_query",
                config.id
            );
        }
        if config
            .semantic_threshold
            .is_some_and(|threshold| !(0.0..=1.0).contains(&threshold))
        {
            bail!("invalid semantic_threshold for {}", config.id);
        }
        let filter = Filter::new(Vec::new(), config.ignore_layers.clone(), None)?;
        let allow = config
            .allow_paths
            .iter()
            .map(|glob| compile_glob(glob))
            .collect::<Result<Vec<_>>>()?;
        let patterns = config
            .patterns
            .iter()
            .map(|value| pattern(value, true))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            filter,
            allow,
            patterns,
            config,
        })
    }

    fn scans(&self, chunk: &IndexedChunk) -> bool {
        self.filter.matches(&chunk.path, &chunk.layer)
            && !self.allow.iter().any(|glob| glob.is_match(&chunk.path))
    }

    fn violation(&self, location: Location) -> Violation {
        Violation {
            rule_id: self.config.id.clone(),
            reason: self.config.reason.clone(),
            location,
        }
    }
}

#[derive(Serialize)]
pub struct Violation {
    pub rule_id: String,
    pub reason: String,
    #[serde(flatten)]
    pub location: Location,
}

#[derive(Serialize)]
pub struct Check {
    pub violations: Vec<Violation>,
    pub incomplete: Vec<String>,
}

pub fn check(
    repo: &Path,
    config: Option<&Path>,
    semantic: bool,
    embedder: &mut Embedder,
) -> Result<Check> {
    let mut index = Index::open(repo)?;
    let config = index
        .root
        .join(config.unwrap_or_else(|| Path::new(".repo-radar-tombstones.toml")));
    let config_data: Config = toml::from_str(
        &fs::read_to_string(&config).with_context(|| format!("read {}", config.display()))?,
    )
    .context("parse tombstones")?;
    let mut seen = BTreeSet::new();
    let rules = config_data
        .rules
        .into_iter()
        .map(|rule| {
            if !seen.insert(rule.id.clone()) {
                bail!("duplicate tombstone {}", rule.id)
            }
            Rule::compile(rule)
        })
        .collect::<Result<Vec<_>>>()?;
    let config_name = relative(&index.root, &config.canonicalize()?);
    let semantic_requested = rules
        .iter()
        .any(|rule| rule.config.semantic_query.is_some());
    let sync = index.sync(embedder, semantic && semantic_requested, false)?;

    let _snapshot = index.db.unchecked_transaction()?;
    let mut violations = BTreeMap::new();
    index.for_chunks(&Filter::default(), |chunk| {
        if chunk.path == config_name {
            return;
        }
        for rule in rules
            .iter()
            .filter(|rule| !rule.patterns.is_empty() && rule.scans(&chunk))
        {
            for (offset, line) in chunk.content.lines().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let folded = fold_yo(line);
                if rule.patterns.iter().any(|regex| regex.is_match(&folded)) {
                    violations
                        .entry((&rule.config.id, chunk.path.clone(), chunk.start + offset))
                        .or_insert_with(|| {
                            rule.violation(Location::new(&chunk, offset, line, Tag::Lex))
                        });
                }
            }
        }
    })?;
    let mut incomplete = Vec::new();
    let mut by_query = HashMap::new();
    for rule in &rules {
        let Some(query) = &rule.config.semantic_query else {
            continue;
        };
        let id = &rule.config.id;
        if let Some(note) = &sync.note {
            incomplete.push(format!("{id}: {}", compact(note, 160)));
            continue;
        }
        if !semantic {
            incomplete.push(format!("{id}: semantic check disabled"));
            continue;
        }
        if !by_query.contains_key(query) {
            by_query.insert(query, dense(&index, query, &Filter::default(), embedder)?);
        }
        match &by_query[query] {
            Ok(scores) => {
                let threshold = rule.config.semantic_threshold.unwrap_or(0.85);
                let words = query_words(query);
                for &(chunk_id, _) in scores.iter().take_while(|&&(_, score)| score >= threshold) {
                    let chunk = index.chunk(chunk_id)?;
                    if chunk.path == config_name || !rule.scans(&chunk) {
                        continue;
                    }
                    let offset = anchor(&chunk.content, &words);
                    let line = chunk.content.lines().nth(offset).unwrap_or_default();
                    violations
                        .entry((id, chunk.path.clone(), chunk.start + offset))
                        .and_modify(|hit| {
                            hit.location.tag = Tag::Both;
                        })
                        .or_insert_with(|| {
                            rule.violation(Location::new(&chunk, offset, line, Tag::Sem))
                        });
                }
            }
            Err(error) => incomplete.push(format!("{id}: {}", compact(error, 160))),
        }
    }
    Ok(Check {
        violations: violations.into_values().collect(),
        incomplete,
    })
}

impl Check {
    pub fn exit_code(&self) -> u8 {
        if !self.violations.is_empty() {
            1
        } else if !self.incomplete.is_empty() {
            2
        } else {
            0
        }
    }

    pub fn text(&self) -> String {
        let mut out = match self.exit_code() {
            0 => "[repo-radar] clean\n".to_owned(),
            1 => format!("[repo-radar] {} violations\n", self.violations.len()),
            _ => "[repo-radar] incomplete\n".to_owned(),
        };
        for violation in &self.violations {
            let hit = &violation.location;
            let _ = writeln!(
                out,
                "{} | {}:{} | {}\n  Reason: {}",
                violation.rule_id, hit.path, hit.line, hit.snippet, violation.reason
            );
        }
        for note in &self.incomplete {
            let _ = writeln!(out, "  {note}");
        }
        out
    }
}
