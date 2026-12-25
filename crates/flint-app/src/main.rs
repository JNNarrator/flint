//! The headless CLI.
//!
//! The graphical shell sits on top of this. Keeping every command available
//! without a display is what makes the engine testable in CI and debuggable on
//! a headless machine.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use flint_core::{Frecency, SlabIndex};
use flint_host::Host;
use flint_platform as platform;
use flint_platform::Root;
use flint_plugin_files::FilesPlugin;
use flint_protocol::Query;

/// Soft ceiling on indexed entries. At the measured ~50 bytes per entry this
/// is roughly 400 MB, and it is the point where the linear scan starts to
/// approach a 16 ms frame on a cold cache. Raise it deliberately, not by
/// accident.
const DEFAULT_MAX_ENTRIES: usize = 8_000_000;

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
    /// Build (or rebuild) the index.
    Index {
        /// Index only this directory; repeatable. Defaults to the whole disk.
        #[arg(long)]
        root: Vec<PathBuf>,
        /// Directory depth to descend below each root.
        #[arg(long, default_value_t = 64)]
        depth: usize,
        /// Hard ceiling on indexed entries.
        #[arg(long, default_value_t = DEFAULT_MAX_ENTRIES)]
        max_entries: usize,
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
    /// Measure query latency.
    Bench {
        #[arg(long, default_value_t = 20)]
        iterations: usize,
        /// Query to benchmark; defaults to a spread of realistic ones.
        query: Option<String>,
    },
    /// Inspect and manage sidecar plugins.
    Plugin {
        #[command(subcommand)]
        action: PluginAction,
    },
    /// Check GitHub for a newer release of Flint itself.
    Update {
        /// Download the installer and verify it, instead of only reporting.
        #[arg(long, conflicts_with = "install")]
        download: bool,
        /// Download, verify, replace this installation in place and restart.
        #[arg(long)]
        install: bool,
    },
    /// Internal: swap in a staged update after the old process has exited.
    #[command(name = "__apply-update", hide = true)]
    ApplyUpdate { manifest: PathBuf },
    /// Move paths into the quarantine, with a preview and an undo record.
    Trash {
        paths: Vec<PathBuf>,
        /// Apply without asking. Without this the plan is only printed.
        #[arg(long)]
        yes: bool,
    },
    /// List what can be undone, or undo one record.
    Undo {
        /// Record id from a previous trash. Omit to list.
        id: Option<String>,
    },
    /// Turn launch-at-login on or off, or report the current state.
    Autostart {
        /// on | off. Omit to report.
        action: Option<String>,
    },
    /// Show the audit trail.
    Audit {
        /// Only records for this plugin.
        #[arg(long)]
        plugin: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Open the graphical launcher.
    #[cfg(feature = "gui")]
    Gui {
        /// Start without showing the panel: the login launch, which waits for
        /// its hotkey instead of opening over whatever the user was doing.
        #[arg(long)]
        autostart: bool,
    },
}

#[derive(Subcommand, Debug)]
enum PluginAction {
    /// List installed plugins and their state.
    List,
    /// Print the plugin directory.
    Dir,
    /// Load the plugin directory once and report what changed.
    Sync,
    /// Pack a plugin directory into a single .flintplugin file.
    Pack {
        /// The plugin directory (contains plugin.toml).
        dir: PathBuf,
        /// Where to write it. Defaults to <id>-<version>.flintplugin here.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Install a plugin from a .flintplugin archive, a directory, or a name
    /// from the registry.
    Install {
        /// A path, or a plugin id like `dev.you.thing`.
        path: String,
        /// Replace an already installed plugin with the same id.
        #[arg(long)]
        force: bool,
        /// Re-download the index instead of using the cached copy.
        #[arg(long)]
        refresh: bool,
    },
    /// Remove an installed plugin entirely: its directory is deleted.
    ///
    /// Unlike disabling, this survives a restart. The id is the plugin's id
    /// (as shown by `flint plugin list`), not a path.
    Uninstall {
        /// The plugin id, e.g. `dev.flint.example`.
        id: String,
    },
    /// Search the plugin registry.
    Search {
        /// What to look for. Empty lists everything.
        #[arg(default_value = "")]
        term: String,
        /// Re-download the index instead of using the cached copy.
        #[arg(long)]
        refresh: bool,
    },
    /// Compare installed plugins with the registry.
    Update {
        /// Re-download the index instead of using the cached copy.
        #[arg(long)]
        refresh: bool,
    },
    /// Rebuild registry/index.json from registry/plugins/*.toml.
    ///
    /// Kept in the launcher rather than a script so the index is produced by
    /// the same parser that reads it: a generator that disagrees with the
    /// reader would only be discovered by users.
    Registry {
        /// The repository root, or the directory containing plugins/.
        #[arg(default_value = "registry")]
        dir: PathBuf,
    },
}

fn main() -> Result<()> {
    // A crash in the graphical shell would otherwise vanish - the Dock app has
    // no console. Write where it happened to a file the next launch reads.
    std::panic::set_hook(Box::new(|info| {
        // A PDF the content indexer could not parse is data, not a crash:
        // writing the crash file would greet the user with a false report.
        if std::thread::current().name() == Some("flint-content-index") {
            return;
        }
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "?".to_string());
        let _ = std::fs::write(
            std::env::temp_dir().join("flint-panic.txt"),
            format!("{location}\n{info}\n"),
        );
    }));
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();
    // A double-clicked .app passes no arguments. Falling back to `stats` there
    // would print to a console nobody can see and quit, so the graphical
    // launcher is the default whenever it is compiled in.
    let default_command = {
        #[cfg(feature = "gui")]
        {
            Command::Gui { autostart: false }
        }
        #[cfg(not(feature = "gui"))]
        {
            Command::Stats
        }
    };
    let command = cli.command.unwrap_or(default_command);
    // The update helper runs from a copy inside the updates directory and must
    // read its manifest before anything cleans that directory.
    if !matches!(command, Command::ApplyUpdate { .. }) {
        flint_host::self_update::cleanup_stale(&platform::data_dir());
    }
    match command {
        Command::Index {
            root,
            depth,
            max_entries,
        } => cmd_index(root, depth, max_entries),
        Command::Search { query, limit, json } => cmd_search(&query, limit, json),
        Command::Update { download, install } => cmd_update(download, install),
        Command::ApplyUpdate { manifest } => {
            flint_host::self_update::run_helper(&manifest)?;
            Ok(())
        }
        Command::Stats => cmd_stats(),
        Command::Bench { iterations, query } => cmd_bench(iterations, query.as_deref()),
        Command::Plugin { action } => cmd_plugin(action),
        Command::Trash { paths, yes } => cmd_trash(paths, yes),
        Command::Undo { id } => cmd_undo(id),
        Command::Autostart { action } => cmd_autostart(action),
        Command::Audit { plugin, limit } => cmd_audit(plugin, limit),
        #[cfg(feature = "gui")]
        Command::Gui { autostart } => cmd_gui(autostart),
    }
}

fn roots_for(root: Vec<PathBuf>, depth: usize) -> Vec<Root> {
    if root.is_empty() {
        platform::full_disk_roots()
    } else {
        root.into_iter().map(|p| Root::new(p, depth)).collect()
    }
}

fn cmd_index(roots: Vec<PathBuf>, depth: usize, max_entries: usize) -> Result<()> {
    let started = Instant::now();
    let roots = roots_for(roots, depth);
    if roots.is_empty() {
        anyhow::bail!("no roots to index");
    }
    for root in &roots {
        println!("  scan {}", root.path.display());
    }

    let mut index = SlabIndex::new();
    let stats = platform::scan_into(&mut index, &roots, max_entries);
    index.finalize();
    let path = platform::index_path();
    index
        .save(&path)
        .with_context(|| format!("writing index to {}", path.display()))?;

    println!(
        "indexed {} entries in {} dirs, {:.1} ms{}",
        stats.entries,
        stats.dirs,
        started.elapsed().as_secs_f64() * 1000.0,
        if stats.truncated {
            " [truncated at max-entries]"
        } else {
            ""
        }
    );
    println!(
        "in-memory {} MB, on-disk {} MB",
        index.memory_bytes() / (1024 * 1024),
        std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) / (1024 * 1024)
    );
    println!("saved {}", path.display());
    Ok(())
}

fn load_index() -> Result<Arc<std::sync::RwLock<SlabIndex>>> {
    let path = platform::index_path();
    let mut index = SlabIndex::load(&path)
        .with_context(|| format!("no index at {} - run 'flint index' first", path.display()))?;
    index.finalize();
    Ok(Arc::new(std::sync::RwLock::new(index)))
}

/// Load the index for the GUI, which must start even when there is none.
///
/// A command line tool may refuse and tell you to run something else. A
/// launcher cannot: the user double-clicked an icon, and the only thing they
/// would see is nothing at all. An empty index plus a background build turns
/// "silently dead" into "ready in a few seconds".
fn load_index_for_gui() -> (Arc<std::sync::RwLock<SlabIndex>>, bool) {
    let path = platform::index_path();
    match SlabIndex::load(&path) {
        Ok(mut index) => {
            index.finalize();
            (Arc::new(std::sync::RwLock::new(index)), false)
        }
        Err(_) => {
            let mut empty = SlabIndex::new();
            empty.finalize();
            (Arc::new(std::sync::RwLock::new(empty)), true)
        }
    }
}

/// Build the host: the built-in file provider plus whatever is installed.
///
/// The built-in goes through the same registry as sidecar plugins, so there is
/// one lookup path and no second-class plugin concept.
fn host_for(index: Arc<std::sync::RwLock<SlabIndex>>) -> Arc<Host> {
    let host = Host::new(Some(platform::plugins_dir()), Some(platform::data_dir()));
    // Search reads the same history the GUI writes; it never records an open.
    let frecency = Arc::new(std::sync::Mutex::new(flint_host::FrecencyStore::load(
        platform::frecency_path(),
    )));
    host.registry()
        .register(Arc::new(FilesPlugin::new(index, frecency)));
    host.discover();
    host
}

/// Keep the index current while the process runs.
///
/// The handle must be kept alive: dropping it stops watching.
fn start_index_watch(
    index: Arc<std::sync::RwLock<SlabIndex>>,
) -> Option<flint_platform::index_watch::WatcherHandle> {
    let roots: Vec<PathBuf> = platform::full_disk_roots()
        .into_iter()
        // Events carry resolved paths, so the watched root must be resolved too
        // or every path will look like a different file.
        .map(|root| root.path.canonicalize().unwrap_or(root.path))
        .collect();
    flint_platform::index_watch::IndexWatcher::new(index, roots).start(platform::index_path())
}

/// Report, download, or install a newer release.
fn cmd_update(download: bool, install: bool) -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    println!("当前版本 {current}");

    let release = flint_host::update::fetch_latest()?;
    // A release that publishes signed metadata is verified before it is
    // offered; a bad one fails here rather than at install time.
    let release = flint_host::update::check_release(release, &platform::data_dir())?;
    let outcome = flint_host::update::compare(current, &release)?;

    let (_current, _latest, release) = match outcome {
        flint_host::update::Outcome::UpToDate { .. } => {
            println!("已是最新。");
            return Ok(());
        }
        flint_host::update::Outcome::Available {
            current,
            latest,
            release,
        } => {
            println!("有新版本：{current} → {latest}\n");
            (current, latest, release)
        }
    };

    if !release.body.trim().is_empty() {
        // The release notes are the "why bother" - print them rather than
        // making the user open a browser to find out.
        for line in release.body.lines().take(30) {
            println!("{line}");
        }
        println!();
    }
    println!("{}", release.html_url);

    let platform = flint_platform::platform_key();
    if install {
        if !cfg!(feature = "gui") {
            println!("\n这个构建没有图形界面，无法原地替换并重启；请用 --download。");
            return Ok(());
        }
        let Some(asset) = release.update_asset_for(platform) else {
            println!("\n这个 release 没有适用于 {platform} 的可原地更新包。");
            return Ok(());
        };
        println!("\n下载 {} 并原地更新…", asset.name);
        // The restart should open the launcher, not replay `update --install`.
        let launch_args = vec!["gui".to_string()];
        flint_host::self_update::install(
            &release,
            platform,
            &flint_platform::data_dir(),
            &launch_args,
        )?;
        println!("更新已就绪，Flint 正在退出并启动新版本。");
        return Ok(());
    }

    let Some(asset) = release.asset_for(platform) else {
        println!("\n这个 release 没有适用于 {platform} 的安装包。");
        return Ok(());
    };

    if !download {
        println!("\n下载：{}", asset.browser_download_url);
        println!("（加 --download 下到 ~/Downloads 并校验；加 --install 原地替换并重启）");
        return Ok(());
    }

    println!("\n下载 {} …", asset.name);
    let downloaded = flint_host::update::download_installer(
        &release,
        platform,
        &flint_platform::downloads_dir(),
    )?;
    // Verify against the release checksums when they exist. Without them the
    // only guarantee is HTTPS, which is worth saying out loud.
    if downloaded.verified {
        let bytes = std::fs::read(&downloaded.path)?;
        let actual = flint_host::sha256::hex_digest(&bytes);
        println!("校验通过（sha256 {actual}）");
    } else {
        println!("这个 release 没有该文件的校验和，只能依赖 HTTPS 传输安全");
    }

    println!("已保存到 {}", downloaded.path.display());
    if cfg!(target_os = "macos") {
        println!("打开 dmg，把 Flint 拖进「应用程序」即可完成升级。");
    } else {
        println!("运行安装程序即可完成升级。");
    }
    Ok(())
}

fn cmd_search(query: &str, limit: usize, json: bool) -> Result<()> {
    let index = load_index()?;
    let _watcher = start_index_watch(index.clone());
    let engine = host_for(index).engine();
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
            "{:>2}. {:<38} {}",
            i + 1,
            truncate(&item.title, 38),
            truncate(item.subtitle.as_deref().unwrap_or(""), 74)
        );
    }
    println!(
        "\n{} results in {:.2} ms{}",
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
    println!(
        "platform  {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    match SlabIndex::load(&platform::index_path()) {
        Ok(index) => {
            println!("entries   {}", index.len());
            println!("dirs      {}", index.stats().dirs);
            println!("memory    {} MB", index.memory_bytes() / (1024 * 1024));
            println!("built in  {:.1} ms", index.stats().build_us as f64 / 1000.0);
        }
        Err(_) => println!("entries   (no index - run 'flint index')"),
    }
    println!(
        "frecency  {} keys",
        Frecency::load(&platform::frecency_path()).len()
    );
    Ok(())
}

/// Latency breakdown: raw scan vs the full threaded path.
fn cmd_bench(iterations: usize, query: Option<&str>) -> Result<()> {
    let index = load_index()?;
    let engine = host_for(index.clone()).engine();
    let samples = ["a", "re", "rep", "term", "conf", "readme", "main", "技术"];

    let mut raw_samples: Vec<u128> = Vec::new();
    let mut full_samples: Vec<u128> = Vec::new();
    let mut by_query: std::collections::BTreeMap<&str, Vec<u128>> =
        std::collections::BTreeMap::new();
    let mut runs = 0u128;

    for _ in 0..iterations.max(1) {
        for sample in samples {
            let needle = query.unwrap_or(sample);
            let started = Instant::now();
            let _ = index
                .read()
                .map(|index| index.scan_only(needle, 100))
                .unwrap_or_default();
            let raw = started.elapsed().as_micros();

            let started = Instant::now();
            let _ = engine.search(&Query::new(needle));
            let full = started.elapsed().as_micros();

            raw_samples.push(raw);
            full_samples.push(full);
            by_query.entry(needle).or_default().push(full);
            runs += 1;
        }
    }

    let stats = |label: &str, mut v: Vec<u128>| {
        v.sort_unstable();
        let pick = |q: f64| v[((v.len() as f64 - 1.0) * q) as usize] as f64 / 1000.0;
        let mean = v.iter().sum::<u128>() as f64 / v.len() as f64 / 1000.0;
        println!(
            "{label:<10}  mean {mean:>6.2}  p50 {:>6.2}  p95 {:>6.2}  max {:>6.2}  ms",
            pick(0.50),
            pick(0.95),
            pick(1.0)
        );
        pick(0.95)
    };

    println!(
        "entries    {}",
        index.read().map(|index| index.len()).unwrap_or(0)
    );
    println!(
        "threads    {}",
        std::env::var("FLINT_THREADS").unwrap_or_else(|_| "auto".into())
    );
    stats("raw scan", raw_samples);
    let p95 = stats("full query", full_samples);
    for (needle, mut v) in by_query {
        v.sort_unstable();
        let worst = v[v.len() - 1] as f64 / 1000.0;
        let median = v[v.len() / 2] as f64 / 1000.0;
        println!("  {needle:<10} p50 {median:>7.2}  max {worst:>7.2} ms");
    }
    if p95 >= 16.0 {
        eprintln!("warning: p95 exceeded one 60fps frame");
    }
    let _ = runs;
    Ok(())
}

/// Plan -> preview -> confirm -> apply, from the command line.
///
/// This exists so the destructive pipeline can be exercised without a plugin:
/// if the frame does not work here, it will not work under a plugin either.
fn cmd_trash(paths: Vec<PathBuf>, yes: bool) -> Result<()> {
    if paths.is_empty() {
        anyhow::bail!("nothing to trash");
    }
    let host = Host::new(None, Some(platform::data_dir()));
    let operation = flint_host::Operation::Trash { paths };

    // `host.plan` records a refusal before returning the error, so a blocked
    // attempt shows up in the audit trail like everything else.
    let plan = host.plan("dev.flint.cli", operation)?;

    println!("计划 {}", plan.id);
    println!("  {}", plan.summary());
    for step in &plan.steps {
        println!("  · {}", step.description);
    }
    for warning in &plan.warnings {
        println!("  ! {warning}");
    }

    if !yes {
        println!();
        println!("这只是预览。加 --yes 才会执行。");
        return Ok(());
    }

    let outcome = host.executor().apply(&plan)?;
    println!();
    println!(
        "已移入隔离区：{} 项，{}",
        outcome.applied.len(),
        flint_host::plan::human_bytes(outcome.bytes)
    );
    if !outcome.skipped.is_empty() {
        println!("跳过（已不存在）：{} 项", outcome.skipped.len());
    }
    println!("撤销：flint undo {}", outcome.record_id);
    Ok(())
}

fn cmd_undo(id: Option<String>) -> Result<()> {
    let host = Host::new(None, Some(platform::data_dir()));
    let mut executor = host.executor();

    let Some(id) = id else {
        let pending = executor.pending_undo();
        if pending.is_empty() {
            println!("没有可撤销的操作");
            return Ok(());
        }
        for record in pending {
            println!(
                "{:<24} {:<18} {}  {}",
                record.id,
                record.plugin,
                record.summary,
                flint_host::plan::human_bytes(record.bytes)
            );
        }
        return Ok(());
    };

    let outcome = executor.undo(&id)?;
    println!("已恢复 {} 项", outcome.restored);
    for (path, reason) in &outcome.failed {
        println!("  失败 {}: {reason}", path.display());
    }
    Ok(())
}

fn cmd_autostart(action: Option<String>) -> Result<()> {
    let current = platform::autostart::state();
    match action.as_deref() {
        None => {
            println!("开机启动：{}", current.label());
            if let platform::autostart::AutostartState::Unsupported(reason) = &current {
                println!("  原因：{reason}");
            }
            if current == platform::autostart::AutostartState::RequiresApproval {
                println!("  需要在「系统设置 → 通用 → 登录项」里批准");
            }
            Ok(())
        }
        Some("on") | Some("enable") => {
            platform::autostart::set(true)?;
            println!("开机启动：{}", platform::autostart::state().label());
            Ok(())
        }
        Some("off") | Some("disable") => {
            platform::autostart::set(false)?;
            println!("开机启动：{}", platform::autostart::state().label());
            Ok(())
        }
        Some(other) => anyhow::bail!("unknown action {other:?}; use on, off, or omit"),
    }
}

fn cmd_audit(plugin: Option<String>, limit: usize) -> Result<()> {
    let host = Host::new(None, Some(platform::data_dir()));
    let audit = host.audit();

    let records: Vec<&flint_host::AuditRecord> = match &plugin {
        Some(id) => audit.for_plugin(id),
        None => audit.records().iter().collect(),
    };
    if records.is_empty() {
        println!(
            "没有审计记录（{}）",
            audit
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        );
        return Ok(());
    }

    for record in records.iter().rev().take(limit) {
        println!(
            "{:<20} {:<18} {:<12} {:<6} {}",
            record.plugin,
            record.capability.as_str(),
            record.action,
            if record.allowed { "允许" } else { "拒绝" },
            record.detail
        );
    }
    Ok(())
}

fn cmd_plugin(action: PluginAction) -> Result<()> {
    let dir = platform::plugins_dir();
    match action {
        PluginAction::Dir => {
            println!("{}", dir.display());
            Ok(())
        }
        PluginAction::List => {
            let host = Host::new(Some(dir.clone()), None);
            host.discover();
            let plugins = host.plugins();
            if plugins.is_empty() {
                println!(
                    "no plugins installed ({} is empty)",
                    host.plugin_dir().unwrap_or(&dir).display()
                );
                return Ok(());
            }
            for info in plugins {
                println!(
                    "{:<28} {:<10} {:<8} {}",
                    info.id,
                    info.version,
                    info.state.label(),
                    info.name
                );
                if let Some(keyword) = &info.keyword {
                    println!("{:<28} 关键词: {keyword} ", "");
                }
                if !info.capabilities.is_empty() {
                    let caps: Vec<String> =
                        info.capabilities.iter().map(|c| format!("{c:?}")).collect();
                    println!("{:<28} 能力: {}", "", caps.join(", "));
                }
                if let flint_host::PluginState::Failed(reason) = &info.state {
                    println!("{:<28} 原因: {reason}", "");
                }
            }
            Ok(())
        }
        PluginAction::Pack { dir, out } => {
            let archive = flint_host::package::pack(&dir, out.as_deref())?;
            println!("已打包：{}", archive.display());
            Ok(())
        }
        PluginAction::Install {
            path,
            force,
            refresh,
        } => {
            let plugins = platform::plugins_dir();
            let as_path = std::path::PathBuf::from(&path);

            // A path that exists is a file or a directory; anything else is a
            // registry id. This keeps one command for both, which is what a
            // user actually wants: "install this thing".
            let manifest = if as_path.is_dir() {
                flint_host::package::install_dir(&as_path, &plugins, force)?
            } else if as_path.is_file() {
                flint_host::package::install(&as_path, &plugins, force)?
            } else {
                let data = platform::data_dir();
                let index = flint_host::registry_client::index(&data, refresh)?;
                let entry = index.get(&path).ok_or_else(|| {
                    anyhow::anyhow!(
                        "{path} is not on disk and not in the registry; try `flint plugin search {path}`"
                    )
                })?;

                // The permissions are shown before the download, not after:
                // a user who would refuse should not have to wait for it.
                println!("{} {} · {}", entry.name, entry.version, entry.license);
                if !entry.summary.is_empty() {
                    println!("{}", entry.summary);
                }
                if !entry.capabilities.is_empty() {
                    println!("\n它会申请这些权限：");
                    for capability in &entry.capabilities {
                        println!("  {}", capability.disclosure());
                    }
                }
                println!();

                let staging = data.join("downloads");
                flint_host::registry_client::install(
                    entry,
                    flint_platform::platform_key(),
                    &plugins,
                    &staging,
                    force,
                )?
            };

            println!(
                "已安装：{} {} → {}",
                manifest.name,
                manifest.version,
                plugins.join(&manifest.id).display()
            );
            println!("重启 Flint 或等两秒，热插拔会自动加载。");
            Ok(())
        }
        PluginAction::Uninstall { id } => {
            let host = Host::new(Some(dir.clone()), None);
            host.discover();
            host.remove_plugin(&id)
                .map_err(|error| anyhow::anyhow!(error))?;
            println!("已移除：{id}");
            println!("重启 Flint 或等两秒，热插拔会把它从列表里清掉。");
            Ok(())
        }
        PluginAction::Search { term, refresh } => {
            let data = platform::data_dir();
            let index = flint_host::registry_client::index(&data, refresh)?;
            let found = flint_host::registry_client::search(&index, &term);

            if found.is_empty() {
                println!("没有找到与 {term:?} 匹配的插件。");
                return Ok(());
            }

            for candidate in found {
                let entry = candidate.entry;
                let note = if candidate.asset.is_some() {
                    String::new()
                } else {
                    "  （不支持这台机器）".to_string()
                };
                println!("{} {}  {}{}", entry.id, entry.version, entry.name, note);
                if !entry.summary.is_empty() {
                    println!("    {}", entry.summary);
                }
                if entry.has_high_risk() {
                    println!("    ⚠ 需要你在每次使用时确认的高风险权限");
                }
            }
            Ok(())
        }
        PluginAction::Update { refresh } => {
            let plugins = platform::plugins_dir();
            let data = platform::data_dir();
            let index = flint_host::registry_client::index(&data, refresh)?;

            let host = Host::new(Some(plugins.clone()), None);
            host.discover();
            let installed = host.plugins();

            if installed.is_empty() {
                println!("还没有安装任何插件。");
                return Ok(());
            }

            let mut behind = 0;
            for info in &installed {
                match index.get(&info.id) {
                    None => println!(
                        "{} {}  （索引里没有，可能是本地开发版本）",
                        info.name, info.version
                    ),
                    Some(entry) if entry.version == info.version => {
                        println!("{} {}  已是最新", info.name, info.version)
                    }
                    Some(entry) => {
                        behind += 1;
                        println!(
                            "{} {} → {}   flint plugin install {} --force",
                            info.name, info.version, entry.version, entry.id
                        )
                    }
                }
            }

            if behind == 0 {
                println!("\n全部已是最新。");
            }
            Ok(())
        }
        PluginAction::Registry { dir } => {
            let plugins = dir.join("plugins");
            let index = flint_host::registry::load_dir(&plugins)?;
            index.validate()?;

            let out = dir.join("index.json");
            let json = serde_json::to_string_pretty(&index)?;
            std::fs::write(&out, json + "\n")?;
            println!("{}: {} 个插件", out.display(), index.entries.len());
            Ok(())
        }
        PluginAction::Sync => {
            let host = Host::new(Some(dir.clone()), None);
            let loaded = host.discover();
            if loaded.is_empty() {
                println!("nothing new to load");
            } else {
                println!("loaded: {}", loaded.join(", "));
            }
            Ok(())
        }
    }
}

#[cfg(feature = "gui")]
fn cmd_gui(autostart: bool) -> Result<()> {
    // A launcher must exist exactly once: two processes would fight over the
    // global hotkey and each hold a full copy of the index. If an instance is
    // already running, ask it to show itself and exit quietly - that is what
    // "open the app again" should mean.
    //
    // The one exception is the login launch: the instance that is already up
    // is doing the job, and a panel popping up at login is never wanted.
    let data_dir = platform::data_dir();
    let _guard = match platform::instance::acquire(&data_dir) {
        Ok(guard) => guard,
        Err(_) => {
            if !autostart {
                match platform::instance::notify_existing(&data_dir) {
                    Ok(()) => eprintln!("Flint is already running; asked it to show its window"),
                    Err(error) => {
                        eprintln!("Flint is already running (could not signal it: {error})")
                    }
                }
            }
            return Ok(());
        }
    };

    let config_path = platform::config_path();
    let (config, error) = flint_config::Config::load_or_default(&config_path);
    if let Some(error) = error {
        // A broken config must not stop the launcher: it is the thing you use
        // to fix the config.
        eprintln!(
            "config: {error}\nusing defaults ({})",
            config_path.display()
        );
    }
    if !config_path.exists() {
        let _ = config.save(&config_path);
        eprintln!("wrote default config to {}", config_path.display());
    }
    let (index, needs_build) = load_index_for_gui();
    // Started from a shortcut or at login, this process owns a console window
    // nobody asked for. Everything the launcher prints goes through tracing,
    // which takes the loss quietly.
    platform::release_own_console();
    flint_ui::run(index, config, needs_build, autostart)
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
