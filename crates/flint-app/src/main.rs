//! The headless CLI.
//!
//! The graphical shell is a thin layer on top of this. Keeping every command
//! available without a display is what makes the engine testable in CI and
//! debuggable on a headless machine.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use flint_core::{FileIndex, Frecency};
use flint_host::{Engine, ProviderRegistry};
use flint_platform as platform;
use flint_platform::Root;
use flint_plugin_files::FilesPlugin;
use flint_protocol::Query;

#[derive(Parser, Debug)]
#[command(
    name = "flint",
    version,
    about = "Flint - a fast, plugin-driven launcher"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Build (or rebuild) the file index.
    Index {
        /// Only index this directory; repeatable. Defaults to the platform roots.
        #[arg(long)]
        root: Vec<PathBuf>,
        /// Directory depth to descend below each root.
        #[arg(long, default_value_t = 4)]
        depth: usize,
    },
    /// Query the index and print ranked results.
    Search {
        query: String,
        #[arg(long, default_value_t = 15)]
        limit: usize,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show what is indexed and where state lives.
    Stats,
    /// Measure index build and query latency.
    Bench {
        #[arg(long, default_value_t = 20)]
        iterations: usize,
        query: Option<String>,
    },
    /// Open the graphical launcher.
    #[cfg(feature = "gui")]
    Gui,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::Stats) {
        Command::Index { root, depth } => cmd_index(root, depth),
        Command::Search { query, limit, json } => cmd_search(&query, limit, json),
        Command::Stats => cmd_stats(),
        Command::Bench { iterations, query } => cmd_bench(iterations, query.as_deref()),
        #[cfg(feature = "gui")]
        Command::Gui => {
            let index = load_index()?;
            flint_ui::run(index)
        }
    }
}

fn cmd_index(roots: Vec<PathBuf>, depth: usize) -> Result<()> {
    let started = Instant::now();
    let roots = if roots.is_empty() {
        platform::default_roots()
    } else {
        roots.into_iter().map(|p| Root::new(p, depth)).collect()
    };

    if roots.is_empty() {
        anyhow::bail!("no roots to index");
    }
    for root in &roots {
        println!("  scan {}", root.path.display());
    }

    let output = platform::scan(&roots);
    let index = FileIndex::new(output.entries, output.elapsed_us, output.roots_scanned);
    let path = platform::index_path();
    index
        .save(&path)
        .with_context(|| format!("writing index to {}", path.display()))?;

    println!(
        "indexed {} entries ({} apps) from {} roots in {:.1}ms{}",
        index.len(),
        index.stats().apps,
        output.roots_scanned,
        started.elapsed().as_secs_f64() * 1000.0,
        if output.truncated { " [truncated]" } else { "" }
    );
    println!("saved {}", path.display());
    Ok(())
}

fn load_index() -> Result<Arc<FileIndex>> {
    let path = platform::index_path();
    let index = FileIndex::load(&path)
        .with_context(|| format!("no index at {} - run 'flint index' first", path.display()))?;
    Ok(Arc::new(index))
}

fn cmd_search(query: &str, limit: usize, json: bool) -> Result<()> {
    let index = load_index()?;
    let mut registry = ProviderRegistry::new();
    registry.register(Arc::new(FilesPlugin::new(index)));
    let engine = Engine::new(registry);

    let result = engine.search(&Query::new(query));

    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }

    if result.items.is_empty() {
        println!("no results for {query:?}");
        return Ok(());
    }

    for (i, item) in result.items.iter().take(limit).enumerate() {
        println!(
            "{:>2}. {:<40} {}",
            i + 1,
            truncate(&item.title, 40),
            item.subtitle.as_deref().unwrap_or("")
        );
    }
    println!(
        "\n{} results in {:.2}ms{}",
        result.items.len(),
        result.took_us as f64 / 1000.0,
        if result.truncated { " (truncated)" } else { "" }
    );
    Ok(())
}

fn cmd_stats() -> Result<()> {
    println!("Flint");
    println!("data dir  {}", platform::data_dir().display());
    println!("index     {}", platform::index_path().display());
    println!("frecency  {}", platform::frecency_path().display());
    println!(
        "platform  {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );

    match FileIndex::load(&platform::index_path()) {
        Ok(index) => {
            println!("entries   {} ({} apps)", index.len(), index.stats().apps);
            println!("roots     {}", index.stats().roots);
            println!("built in  {:.1}ms", index.stats().build_us as f64 / 1000.0);
        }
        Err(_) => println!("entries   (no index - run 'flint index')"),
    }
    let frecency = Frecency::load(&platform::frecency_path());
    println!("frecency  {} keys", frecency.len());
    Ok(())
}

fn cmd_bench(iterations: usize, query: Option<&str>) -> Result<()> {
    let index = load_index()?;
    let mut registry = ProviderRegistry::new();
    registry.register(Arc::new(FilesPlugin::new(index)));
    let engine = Engine::new(registry);

    let samples = ["a", "re", "rep", "term", "conf", "readme", "main"];
    let mut worst = 0u128;
    let mut total = 0u128;

    for _ in 0..iterations.max(1) {
        for sample in samples {
            let text = query.unwrap_or(sample);
            let started = Instant::now();
            let _ = engine.search(&Query::new(text));
            let elapsed = started.elapsed().as_micros();
            total += elapsed;
            worst = worst.max(elapsed);
        }
    }

    let runs = (iterations.max(1) * samples.len()) as u128;
    println!("providers   {}", engine.registry().len());
    println!("runs        {runs}");
    println!("mean        {:.2}ms", total as f64 / runs as f64 / 1000.0);
    println!("worst       {:.2}ms", worst as f64 / 1000.0);
    if worst >= 16_000 {
        eprintln!("warning: worst-case query exceeded one 60fps frame");
    }
    Ok(())
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
