//! Runs queries off the UI thread.
//!
//! A query fans out to every provider, and a plugin answers over a pipe with a
//! 400ms timeout. Doing that on the frame thread freezes typing for as long as
//! the slowest plugin takes. The worker here is a single dedicated thread:
//!
//! - the UI submits a [`Query`] and gets its frame back immediately;
//! - pending submissions are **coalesced** - only the newest text is worth
//!   answering, so a burst of keystrokes costs one query, not five;
//! - every answer carries the generation it was asked for, so the UI can drop
//!   one that arrived after the user typed again (see `LauncherState`).
//!
//! One thread, not a pool: the engine's providers are already parallel inside
//! `Engine::search`, and serialising whole queries keeps "newest wins" simple.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use flint_protocol::{Query, QueryResult};

use crate::engine::Engine;

/// One answered query, tagged with the generation it was asked for.
#[derive(Debug, Clone)]
pub struct QueryOutcome {
    pub generation: u64,
    pub result: QueryResult,
}

/// A query thread plus the channels the UI talks to it through.
pub struct QueryWorker {
    engine: Arc<Engine>,
    queries: Sender<Query>,
    outcomes: Sender<QueryOutcome>,
    answers: Receiver<QueryOutcome>,
    /// `None` when the thread could not be started; queries then run inline.
    thread: Option<std::thread::JoinHandle<()>>,
}

impl QueryWorker {
    pub fn spawn(engine: Arc<Engine>) -> Self {
        let (queries, query_rx) = channel::<Query>();
        let (outcomes, answers) = channel::<QueryOutcome>();

        let worker_engine = engine.clone();
        let worker_outcomes = outcomes.clone();
        let thread = std::thread::Builder::new()
            .name("flint-query".into())
            .spawn(move || run(worker_engine, query_rx, worker_outcomes))
            .map_err(|error| {
                tracing::error!(target: "flint", %error, "query thread failed to start");
            })
            .ok();

        Self {
            engine,
            queries,
            outcomes,
            answers,
            thread,
        }
    }

    /// Hand a query to the worker. Returns immediately.
    pub fn submit(&self, query: Query) {
        if self.thread.is_some() {
            let _ = self.queries.send(query);
            return;
        }
        // No thread: answer on the caller's thread rather than leaving the UI
        // waiting for an answer that can never come.
        let result = self.engine.search(&query);
        let _ = self.outcomes.send(QueryOutcome {
            generation: query.generation,
            result,
        });
    }

    /// The next answer, if one has arrived.
    pub fn try_recv(&self) -> Option<QueryOutcome> {
        self.answers.try_recv().ok()
    }
}

fn run(engine: Arc<Engine>, queries: Receiver<Query>, outcomes: Sender<QueryOutcome>) {
    while let Ok(mut query) = queries.recv() {
        // Coalesce: everything already queued is older than `query`, so it
        // would only be dropped by the UI anyway.
        while let Ok(newer) = queries.try_recv() {
            query = newer;
        }
        let result = engine.search(&query);
        if outcomes
            .send(QueryOutcome {
                generation: query.generation,
                result,
            })
            .is_err()
        {
            // The window is gone.
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use flint_protocol::LauncherItem;

    use crate::provider::{Provider, ProviderRegistry};

    struct Counting {
        calls: Arc<AtomicUsize>,
        delay: Duration,
    }

    impl Provider for Counting {
        fn id(&self) -> &str {
            "dev.test.counting"
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            std::thread::sleep(self.delay);
            vec![LauncherItem::new(1, "x").source("dev.test.counting")]
        }
    }

    fn worker_with(calls: Arc<AtomicUsize>, delay: Duration) -> QueryWorker {
        let registry = Arc::new(ProviderRegistry::new());
        registry.register(Arc::new(Counting { calls, delay }));
        QueryWorker::spawn(Arc::new(Engine::new(registry)))
    }

    /// Wait for the answer to one generation, ignoring older ones.
    fn answer_for(worker: &QueryWorker, generation: u64) -> QueryOutcome {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(outcome) = worker.try_recv()
                && outcome.generation == generation
            {
                return outcome;
            }
            assert!(Instant::now() < deadline, "no answer within two seconds");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn query(generation: u64) -> Query {
        Query {
            text: "x".into(),
            generation,
        }
    }

    #[test]
    fn the_answer_carries_the_generation_it_was_asked_for() {
        let worker = worker_with(Arc::new(AtomicUsize::new(0)), Duration::ZERO);
        worker.submit(query(3));
        let outcome = answer_for(&worker, 3);
        assert_eq!(outcome.result.items.len(), 1);
    }

    #[test]
    fn a_burst_of_keystrokes_does_not_run_every_query() {
        let calls = Arc::new(AtomicUsize::new(0));
        let worker = worker_with(calls.clone(), Duration::from_millis(40));

        worker.submit(query(1));
        worker.submit(query(2));
        worker.submit(query(3));

        let outcome = answer_for(&worker, 3);
        assert_eq!(outcome.generation, 3, "the newest text is the answer");
        assert!(
            calls.load(Ordering::Acquire) <= 2,
            "queued generations must be skipped, not answered"
        );
    }
}
