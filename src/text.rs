use regex::Regex;
use rust_stemmers::{Algorithm, Stemmer};
use std::{path::Path, sync::LazyLock};

pub const LAYERS: &[&str] = &["code", "ui", "docs", "tests", "config", "scripts"];
pub const MAX_BYTES: u64 = 512 * 1024;

pub fn normalize(text: &str) -> String {
    text.to_lowercase().replace('ё', "е")
}

pub fn tokens(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut start = 0;
    let mut previous = ' ';
    for (i, c) in text.char_indices() {
        if !c.is_alphanumeric() || (previous.is_lowercase() && c.is_uppercase()) {
            if start < i {
                words.push(normalize(&text[start..i]));
            }
            start = i + if c.is_alphanumeric() { 0 } else { c.len_utf8() };
        }
        previous = c;
    }
    if start < text.len() {
        words.push(normalize(&text[start..]));
    }
    words
}

pub fn stem(word: &str) -> String {
    static RU: LazyLock<Stemmer> = LazyLock::new(|| Stemmer::create(Algorithm::Russian));
    static EN: LazyLock<Stemmer> = LazyLock::new(|| Stemmer::create(Algorithm::English));
    if word.starts_with(|c: char| ('а'..='я').contains(&c)) {
        RU.stem(word).into_owned()
    } else {
        EN.stem(word).into_owned()
    }
}

pub fn index_tokens(parts: &[&str]) -> String {
    parts
        .iter()
        .flat_map(|part| tokens(part))
        .map(|word| stem(&word))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn excluded(name: &str, directory: bool) -> bool {
    let name = name.to_ascii_lowercase();
    if directory {
        return matches!(
            name.as_str(),
            "target"
                | "node_modules"
                | ".git"
                | ".venv"
                | "runtime"
                | "dist"
                | "build"
                | "__pycache__"
                | ".pytest_cache"
                | ".ruff_cache"
        );
    }
    name == ".git"
        || name.contains(".min.")
        || name.contains(".sqlite")
        || matches!(
            name.as_str(),
            "package-lock.json" | "npm-shrinkwrap.json" | "cache.db"
        )
        || matches!(
            name.rsplit_once('.').map(|(_, ext)| ext),
            Some(
                "lock"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "webp"
                    | "gif"
                    | "ico"
                    | "avif"
                    | "mp4"
                    | "mov"
                    | "webm"
                    | "mp3"
                    | "wav"
                    | "zip"
                    | "gz"
                    | "7z"
                    | "tar"
                    | "woff"
                    | "woff2"
                    | "ttf"
                    | "pdf"
                    | "exe"
                    | "dll"
                    | "pdb"
                    | "obj"
                    | "so"
                    | "dylib"
                    | "a"
                    | "onnx"
                    | "bin"
                    | "log"
            )
        )
}

fn extension(path: &str) -> &str {
    Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
}

pub fn layer(path: &str) -> &'static str {
    let path = path.to_ascii_lowercase();
    let name = path.rsplit('/').next().unwrap_or(&path);
    let ext = extension(&path);
    let components: Vec<_> = path.split('/').collect();
    let in_dir = |names: &[&str]| {
        components[..components.len() - 1]
            .iter()
            .any(|p| names.contains(p))
    };
    if in_dir(&["tests", "test", "__tests__", "spec", "specs"])
        || name.starts_with("test_")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with("_test.go")
    {
        "tests"
    } else if in_dir(&["docs", "doc", "documentation"])
        || matches!(ext, "md" | "mdx" | "rst" | "adoc")
        || name.starts_with("readme")
        || matches!(name, "license" | "copying" | "changelog")
    {
        "docs"
    } else if in_dir(&["config", "configs", ".github"])
        || name.starts_with(".env")
        || matches!(
            ext,
            "json" | "jsonc" | "yaml" | "yml" | "toml" | "ini" | "cfg"
        )
        || matches!(
            name,
            "dockerfile" | "caddyfile" | ".editorconfig" | ".gitignore"
        )
    {
        "config"
    } else if in_dir(&["ui", "frontend", "templates", "views", "components"])
        || matches!(
            ext,
            "html" | "htm" | "css" | "scss" | "sass" | "tsx" | "jsx" | "vue" | "svelte"
        )
    {
        "ui"
    } else if in_dir(&["scripts", "tools"]) || matches!(ext, "sh" | "ps1" | "bat" | "cmd") {
        "scripts"
    } else {
        "code"
    }
}

#[derive(Debug)]
pub struct Chunk {
    pub start: usize,
    pub end: usize,
    pub symbol: String,
    pub heading: String,
    pub content: String,
}

static PY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([ \t]*)(?:(?:async\s+)?(def)|(?:(class)))\s+([\p{L}_][\p{L}\p{N}_]*)").unwrap()
});
static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^(?:(?:pub(?:\([^)]*\))?|export|default|async|unsafe|extern|static|private|protected|public|internal|sealed|abstract|partial)\s+)*(?:function\*?|fn|func(?:\s+\([^)]*\))?|class|struct|interface|enum|trait|mod|namespace|impl|record|type)\s+([\w$]+)"
).unwrap()
});
static METHOD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^(?:(?:export\s+)?(?:const|let|var)\s+([\w$]+)\s*=.*(?:=>|function\b)|(?:(?:public|private|protected|internal|virtual|override|static|async|readonly|export|unsafe|sealed)\s+)+(?:[\w.<>,\[\]?]+\s+)*([\w$]+)\s*\(|([\w$]+)\s*\([^;{}]*\)\s*\{)"
).unwrap()
});
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^<(main|nav|header|footer|section|article|aside|h[1-6]|form|script|style|template)\b[^>]*").unwrap()
});
static KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^(?:"([^"]+)"|'([^']+)'|([\w.-]+))\s*[:=]"#).unwrap());

fn first_capture(captures: regex::Captures<'_>) -> &str {
    captures.iter().skip(1).flatten().next().unwrap().as_str()
}

pub fn chunks(path: &str, text: &str) -> Vec<Chunk> {
    let path = path.to_ascii_lowercase();
    let name = path.rsplit('/').next().unwrap_or(&path);
    let ext = extension(&path);
    let env = name.starts_with(".env");
    let env_example = [".example", ".sample", ".template", ".dist"]
        .iter()
        .any(|suffix| name.ends_with(suffix));
    let lines: Vec<&str> = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| {
            if line.len() > 2_000 {
                ""
            } else if env && !env_example {
                // Index environment variable names while keeping their values out of the cache.
                line.split_once('=').map_or(line, |(key, _)| key)
            } else {
                line
            }
        })
        .collect();

    let mut sections = vec![(0, String::new(), String::new())];
    let mut headings: Vec<(usize, &str)> = Vec::new();
    let mut classes: Vec<(usize, &str)> = Vec::new();
    let mut fence = None;
    let mut json_indent = None;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        let mut heading = String::new();
        let symbol = match ext {
            "md" | "mdx" => {
                let marker = trimmed.chars().next();
                if marker.is_some_and(|c| c == '~' || c == '\x60') {
                    let count = trimmed.chars().take_while(|c| Some(*c) == marker).count();
                    if count >= 3 {
                        match fence {
                            None => fence = Some((marker, count)),
                            Some((open, width))
                                if open == marker
                                    && count >= width
                                    && trimmed[count..].trim().is_empty() =>
                            {
                                fence = None
                            }
                            _ => {}
                        }
                        continue;
                    }
                }
                let level = trimmed.bytes().take_while(|&c| c == b'#').count();
                if fence.is_some()
                    || !(1..=6).contains(&level)
                    || trimmed.as_bytes().get(level) != Some(&b' ')
                {
                    continue;
                }
                headings.retain(|(old, _)| *old < level);
                headings.push((level, trimmed[level..].trim().trim_end_matches('#').trim()));
                heading = headings
                    .iter()
                    .map(|(_, title)| *title)
                    .collect::<Vec<_>>()
                    .join(" > ");
                heading.clone()
            }
            "py" => {
                let Some(captures) = PY.captures(line) else {
                    continue;
                };
                let ident = captures.get(4).unwrap().as_str();
                if indent != 0
                    && classes
                        .last()
                        .is_none_or(|(depth, _)| indent <= *depth || indent > *depth + 4)
                {
                    continue;
                }
                classes.retain(|(depth, _)| *depth < indent);
                let symbol = classes
                    .last()
                    .map_or_else(|| ident.to_owned(), |(_, class)| format!("{class}.{ident}"));
                if captures.get(3).is_some() {
                    classes.push((indent, ident));
                }
                symbol
            }
            "json" | "jsonc" | "yaml" | "yml" | "toml" | "ini" | "cfg" => {
                if i.saturating_sub(sections.last().unwrap().0) < 24 {
                    continue;
                }
                if indent == 0
                    && trimmed.starts_with('[')
                    && trimmed.ends_with(']')
                    && trimmed.len() > 2
                {
                    trimmed.trim_matches(['[', ']']).to_owned()
                } else {
                    let Some(key) = KEY.captures(trimmed) else {
                        continue;
                    };
                    let top_level = if matches!(ext, "json" | "jsonc") {
                        indent == *json_indent.get_or_insert(indent)
                    } else {
                        indent == 0
                            && (sections.len() == 1
                                || !lines[sections.last().unwrap().0].starts_with('['))
                    };
                    if !top_level {
                        continue;
                    }
                    first_capture(key).to_owned()
                }
            }
            _ if env => {
                if i.saturating_sub(sections.last().unwrap().0) < 24 {
                    continue;
                }
                let key = trimmed.strip_prefix("export ").unwrap_or(trimmed);
                let key = key.split_once('=').map_or(key, |(key, _)| key).trim();
                if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    continue;
                }
                key.to_owned()
            }
            _ => {
                if let Some(captures) = DECLARATION
                    .captures(trimmed)
                    .or_else(|| METHOD.captures(trimmed))
                {
                    let symbol = first_capture(captures);
                    if matches!(
                        symbol,
                        "if" | "switch" | "for" | "while" | "catch" | "match" | "else"
                    ) {
                        continue;
                    }
                    symbol.to_owned()
                } else if let Some(tag) = TAG.find(trimmed) {
                    tag.as_str().to_owned()
                } else if ext == "css" && indent == 0 && trimmed.ends_with('{') {
                    if i.saturating_sub(sections.last().unwrap().0) < 24 {
                        continue;
                    }
                    trimmed.trim_end_matches('{').trim_end().to_owned()
                } else if let Some(title) = trimmed
                    .strip_prefix("//")
                    .or_else(|| trimmed.strip_prefix("/*"))
                {
                    let title = title.trim();
                    if !title.starts_with(['=', '-', '*']) || title.len() < 5 {
                        continue;
                    }
                    title.trim_matches(['-', '=', '*', '/', ' ']).to_owned()
                } else {
                    continue;
                }
            }
        };
        sections.push((i, symbol, heading));
    }

    let max = if matches!(ext, "md" | "mdx") { 60 } else { 80 };
    sections.push((lines.len(), String::new(), String::new()));
    let mut result = Vec::new();
    for pair in sections.windows(2) {
        let (mut start, symbol, heading) = (pair[0].0, &pair[0].1, &pair[0].2);
        let limit = pair[1].0;
        while start < limit {
            let end = (start + max).min(limit);
            if lines[start..end].iter().any(|line| !line.trim().is_empty()) {
                result.push(Chunk {
                    start: start + 1,
                    end,
                    symbol: symbol.clone(),
                    heading: heading.clone(),
                    content: lines[start..end].join("\n"),
                });
            }
            if end == limit {
                break;
            }
            start = end - 8;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_and_english_stems_match() {
        let standard = stem(&normalize("звезд"));
        assert_eq!(stem(&normalize("ЗВЁЗДАМИ")), standard);
        assert_eq!(stem(&normalize("звёзд")), standard);
        assert_eq!(stem("stars"), stem("star"));
        assert_eq!(tokens("sendInvoice"), ["send", "invoice"]);
    }

    #[test]
    fn preserves_structure_and_lines() {
        let md = chunks("a.md", "# Main\nintro\n## Child\ntext\n");
        assert_eq!(
            (md[1].start, md[1].end, md[1].heading.as_str()),
            (3, 4, "Main > Child")
        );
        let py = chunks(
            "a.py",
            "class Store:\n    async def finish(self):\n        pass\n\ndef create_order():\n    pass\n",
        );
        assert_eq!((py[1].start, py[1].symbol.as_str()), (2, "Store.finish"));
        assert_eq!((py[2].start, py[2].symbol.as_str()), (5, "create_order"));
        let js = chunks(
            "a.ts",
            "export function create() {\n  return 3;\n}\nconst edit = () => 4;\n",
        );
        assert_eq!((js[1].start, js[1].symbol.as_str()), (4, "edit"));
    }

    #[test]
    fn overlaps_without_losing_lines() {
        let text = vec!["line"; 120].join("\n");
        let chunks = chunks("a.rs", &text);
        assert_eq!((chunks[0].start, chunks[0].end), (1, 80));
        assert_eq!((chunks[1].start, chunks[1].end), (73, 120));
    }
}
