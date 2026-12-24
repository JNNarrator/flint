//! Engine-level baseline for the full-disk index.
//!
//! Run with:
//!
//! ```sh
//! cargo bench -p flint-core
//! ```
//!
//! Deliberately dependency-free (`harness = false`): a criterion run would add
//! a build dependency for numbers that are meant to be read, not gated. What
//! this prints is the *engine* cost of one query - not the launcher's first
//! frame, and not the hotkey-to-window path. Those are measured separately so
//! the two are never confused (Lumen's benchmark notes make the same point).
//!
//! The corpus is synthetic and deterministic. It is not a claim about a real
//! disk: the point is to compare Flint against its own previous run, and to
//! have a number before deciding whether the index needs a new data structure.

use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

use flint_core::{Kind, SlabIndex};

/// Queries the benchmark runs. Chosen to hit every path in `SlabIndex::search`:
/// the ASCII prefix view (`a`, `ch`), the substring scan (`chrome`, `main`),
/// multi-byte CJK (`微信`), an alias (`wx`), two words (`visual studio`), and a
/// miss.
const QUERIES: &[&str] = &[
    "a",
    "ch",
    "chrome",
    "main",
    "微信",
    "wx",
    "visual studio",
    "zzzz-not-found",
];

const LIMIT: usize = 20;

fn main() {
    println!(
        "flint-core index baseline: {} {} / {} thread(s)",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    );
    println!(
        "queries: {} | limit: {LIMIT} | synthetic corpus (deterministic seed)",
        QUERIES.len()
    );
    println!();

    check_correctness();

    for entries in [100_000usize, 1_000_000] {
        run_size(entries);
    }
}

/// A tiny deterministic PRNG: same corpus on every machine, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn pick<'a, T>(&mut self, values: &'a [T]) -> &'a T {
        &values[(self.next() as usize) % values.len()]
    }
}

const WORDS: &[&str] = &[
    "chrome", "chart", "main", "index", "report", "notes", "visual", "studio", "config", "build",
    "test", "README",
];

const EXTENSIONS: &[&str] = &["rs", "md", "json", "png", "pdf", "log", "toml", "txt"];

const DIR_COUNT: usize = 512;

fn build(entries: usize) -> SlabIndex {
    let mut index = SlabIndex::new();
    let dirs: Vec<u32> = (0..DIR_COUNT)
        .map(|d| index.intern_dir(&PathBuf::from(format!("/Users/bench/project-{d:04}/src"))))
        .collect();
    let mut rng = Rng(0x5EED_1234);

    for i in 0..entries {
        let dir = dirs[(rng.next() as usize) % dirs.len()];
        match rng.next() % 100 {
            // Applications: a few names a person would actually type.
            0..=2 => {
                let name = format!("App-{i}.app");
                index.push(dir, Kind::App, &name);
            }
            // A pinyin alias, the way 微信 is found by typing `wx`.
            3..=5 => {
                let name = format!("微信{i}");
                index.push(dir, Kind::App, &name);
                let node = (index.len() - 1) as u32;
                index.set_alias(node, "weixin");
            }
            // Ordinary files.
            6..=79 => {
                let word = rng.pick(WORDS);
                let extension = rng.pick(EXTENSIONS);
                let name = format!("{word}-{i}.{extension}");
                index.push(dir, Kind::File, &name);
            }
            80..=95 => {
                let name = format!("会议记录-{i}.md");
                index.push(dir, Kind::File, &name);
            }
            _ => {
                let name = format!("{i}.tmp");
                index.push(dir, Kind::File, &name);
            }
        }
    }

    index.finalize();
    index
}

fn percentile(sorted_micros: &[f64], fraction: f64) -> f64 {
    if sorted_micros.is_empty() {
        return 0.0;
    }
    let index = ((sorted_micros.len() - 1) as f64 * fraction).round() as usize;
    sorted_micros[index]
}

fn run_size(entries: usize) {
    let started = Instant::now();
    let index = build(entries);
    let build_time = started.elapsed();

    let memory = index.memory_bytes();
    println!(
        "entries: {entries}  build: {:.0} ms  memory: {:.1} MiB  ({:.0} B/entry)",
        build_time.as_secs_f64() * 1000.0,
        memory as f64 / (1024.0 * 1024.0),
        memory as f64 / entries as f64,
    );

    // Cold start: what a launch pays to bring the index back from disk.
    let path = std::env::temp_dir().join(format!("flint-bench-{entries}.bin"));
    let save_started = Instant::now();
    index.save(&path).expect("save the synthetic index");
    let save_time = save_started.elapsed();
    let load_started = Instant::now();
    let loaded = SlabIndex::load(&path).expect("load the synthetic index");
    let load_time = load_started.elapsed();
    let _ = std::fs::remove_file(&path);
    println!(
        "save: {:.0} ms  load: {:.0} ms  ({} entries back)",
        save_time.as_secs_f64() * 1000.0,
        load_time.as_secs_f64() * 1000.0,
        loaded.len()
    );

    // 50 iterations for the small index, 20 for the million-entry one: enough
    // for p95/p99 to mean something without making `cargo bench` a coffee break.
    let iterations = if entries >= 1_000_000 { 20 } else { 50 };

    println!(
        "  {:<18} {:>10} {:>10} {:>10} {:>10}",
        "query", "p50 ms", "p95 ms", "p99 ms", "hits"
    );
    for query in QUERIES {
        // Warm up: the first call pays page faults and branch prediction.
        for _ in 0..3 {
            black_box(index.search(black_box(query), LIMIT));
        }

        let mut micros = Vec::with_capacity(iterations);
        let mut hits = 0;
        for _ in 0..iterations {
            let started = Instant::now();
            let found = index.search(black_box(query), LIMIT);
            micros.push(started.elapsed().as_secs_f64() * 1_000_000.0);
            hits = found.len();
        }
        micros.sort_by(|a, b| a.total_cmp(b));

        println!(
            "  {:<18} {:>10.3} {:>10.3} {:>10.3} {:>10}",
            query,
            percentile(&micros, 0.50) / 1000.0,
            percentile(&micros, 0.95) / 1000.0,
            percentile(&micros, 0.99) / 1000.0,
            hits
        );
    }
    println!();
}

/// Sanity checks that run before any timing, so a broken index cannot produce
/// fast numbers for the wrong answer.
fn check_correctness() {
    let index = build(20_000);
    let needle = "zebraunique";
    // Planted so the check does not depend on the generator's distribution.
    let mut planted = build(20_000);
    let dir = planted.intern_dir(&PathBuf::from("/Users/bench/planted"));
    planted.push(dir, Kind::File, "ZebraUniqueBenchmark.txt");
    planted.finalize();

    let hits = planted.search(needle, LIMIT);
    assert!(!hits.is_empty(), "a planted name must be found");
    assert_eq!(
        planted.name(hits[0].node),
        "ZebraUniqueBenchmark.txt",
        "the planted name must rank first"
    );

    for query in QUERIES {
        // `wx` matches through the pinyin alias, so the *name* need not contain
        // it. The alias path has its own coverage in `slab.rs`.
        if *query == "wx" {
            continue;
        }
        let folded = query.to_lowercase();
        for hit in index.search(query, LIMIT) {
            let name = index.name(hit.node).to_lowercase();
            assert!(
                name.contains(&folded),
                "{query:?} matched {:?}, which does not contain it",
                index.name(hit.node)
            );
        }
    }

    // A miss stays a miss.
    assert!(
        index.search("zzzz-not-found", LIMIT).is_empty(),
        "an absent query must return nothing"
    );

    println!("correctness: planted name ranks first; no false positives; miss is empty");
}
