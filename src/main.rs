mod audit;
mod index;
mod mcp;
mod search;
mod text;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use index::{Embedder, Filter, Index};
use search::{Mode, SearchOptions};
use serde::Serialize;
use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    time::Instant,
};

#[derive(Parser)]
#[command(version, about = "Semantic and lexical repository search")]
struct Cli {
    #[arg(long, global = true, help = "Skip model download and inference")]
    lexical_only: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Search code and documentation.
    Search {
        repo: PathBuf,
        query: String,
        #[arg(long, value_enum, default_value = "hybrid")]
        mode: Mode,
        #[command(flatten)]
        filter: Filters,
        #[arg(long, default_value_t = 12)]
        limit: usize,
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(1..=4))]
        context: u8,
        #[arg(long)]
        full: bool,
        #[arg(long)]
        json: bool,
    },
    /// Find leftover feature references by layer.
    Sweep {
        repo: PathBuf,
        #[arg(long)]
        topic: String,
        #[arg(
            long,
            value_delimiter = ',',
            help = "Comma-separated literals or re: patterns"
        )]
        terms: Vec<String>,
        #[command(flatten)]
        filter: Filters,
        #[arg(
            long,
            default_value_t = 12,
            help = "Cap semantic candidates. All term matches are shown"
        )]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Check declarative tombstone rules.
    Check {
        repo: PathBuf,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Update the index and show its status.
    Index {
        repo: PathBuf,
        #[arg(long)]
        rebuild: bool,
        #[arg(long)]
        json: bool,
    },
    /// Run the MCP server over stdio.
    Mcp,
}

#[derive(Args)]
struct Filters {
    #[arg(long, value_delimiter = ',')]
    layer: Vec<String>,
    #[arg(long, value_delimiter = ',')]
    exclude_layer: Vec<String>,
    #[arg(long)]
    glob: Option<String>,
}

impl Filters {
    fn build(self) -> Result<Filter> {
        Filter::new(self.layer, self.exclude_layer, self.glob.as_deref())
    }
}

fn report(value: &impl Serialize, json: bool, text: impl FnOnce() -> String) -> Result<()> {
    let mut out = io::stdout().lock();
    if json {
        serde_json::to_writer(&mut out, value)?;
        writeln!(out)?;
    } else {
        out.write_all(text().as_bytes())?;
    }
    Ok(())
}

fn run(cli: Cli) -> Result<u8> {
    let mut embedder = Embedder::default();
    let semantic = !cli.lexical_only;
    if semantic {
        // Set before indexing starts worker threads. fastembed uses HF_HOME in preference to its option.
        unsafe {
            std::env::set_var("HF_HOME", index::cache_root()?.join("models"));
        }
    }
    match cli.command {
        Command::Search {
            repo,
            query,
            mode,
            filter,
            limit,
            context,
            full,
            json,
        } => {
            let opts = SearchOptions {
                filter: filter.build()?,
                mode: if semantic { mode } else { Mode::Lexical },
                limit,
                context: context.into(),
                full,
            };
            let result = search::search(&repo, &query, opts, &mut embedder)?;
            report(&result, json, || result.text())?;
        }
        Command::Sweep {
            repo,
            topic,
            terms,
            filter,
            limit,
            json,
        } => {
            let result = audit::sweep(
                &repo,
                &topic,
                &terms,
                filter.build()?,
                limit,
                semantic,
                &mut embedder,
            )?;
            report(&result, json, || result.text())?;
        }
        Command::Check { repo, config, json } => {
            let result = audit::check(&repo, config.as_deref(), semantic, &mut embedder)?;
            report(&result, json, || result.text())?;
            return Ok(result.exit_code());
        }
        Command::Index {
            repo,
            rebuild,
            json,
        } => {
            let start = Instant::now();
            let mut index = Index::open(&repo)?;
            let sync = index.sync(&mut embedder, semantic, rebuild)?;
            let status = index.status(&sync, semantic, start.elapsed())?;
            report(&status, json, || {
                format!(
                    "[repo-radar] {} files · {} chunks · {} vectors · {} updated · {} bytes · {}ms\n{}\n",
                    status.files,
                    status.chunks,
                    status.vectors,
                    status.updated,
                    status.cache_bytes,
                    status.elapsed_ms,
                    search::compact(&status.model, 180)
                )
            })?;
        }
        Command::Mcp => mcp::serve(cli.lexical_only)?,
    }
    Ok(0)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(err)
            if err
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("[repo-radar] {err:#}");
            ExitCode::from(2)
        }
    }
}
