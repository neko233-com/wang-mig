use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::profiler::{ProfileEntry, Profiler, SharedProfiler, SharedProfilerState};

/// Snapshot of the interpreter state exposed by `wang analysis`.
#[derive(Clone, Debug, Default)]
pub struct AnalysisState {
    pub status: String,
    pub stack: Vec<String>,
    pub live_slots: usize,
    pub calls: u64,
    /// Actual invocations using a verified private scalar register program.
    pub register_calls: u64,
    /// Private register calls that copied scalar words directly to a leaf.
    pub direct_register_leaf_calls: u64,
    pub exit_code: Option<i64>,
    pub error: Option<String>,
    pub error_detail: Option<String>,
    pub elapsed_ms: f64,
    pub profile: Vec<ProfileEntry>,
    pub updated_ms: u128,
    /// Call-tree edges observed so far: `(caller, callee)` qualified names,
    /// deduplicated and sorted. Reconstructs the call tree behind the profile.
    pub edges: Vec<(String, String)>,
    /// Total tracked Wang heap allocations on this thread at snapshot time.
    /// Runtime evidence for the `@NoAlloc` contract.
    pub allocations: u64,
}

impl AnalysisState {
    fn touch(&mut self) {
        self.updated_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
    }
}

struct PublishedAnalysis {
    // The profile is filled only in a returned snapshot, never in this view.
    view: AnalysisState,
    live_profiler: Option<Weak<SharedProfilerState>>,
    finished_profile: Option<Arc<Vec<ProfileEntry>>>,
    edges: Vec<(String, String)>,
}

impl PublishedAnalysis {
    fn active_profiler(&self) -> Option<SharedProfiler> {
        if self.view.status != "running" {
            return None;
        }
        self.live_profiler.as_ref()?.upgrade()
    }
}

/// Thread-safe sink shared by the VM and an analysis server.
#[derive(Clone)]
pub struct AnalysisSink {
    state: Arc<Mutex<PublishedAnalysis>>,
    calls: Arc<AtomicU64>,
    register_calls: Arc<AtomicU64>,
    direct_register_leaf_calls: Arc<AtomicU64>,
}

impl Default for AnalysisSink {
    fn default() -> Self {
        Self::new()
    }
}

impl AnalysisSink {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(PublishedAnalysis {
                view: AnalysisState {
                    status: "starting".to_string(),
                    ..AnalysisState::default()
                },
                live_profiler: None,
                finished_profile: None,
                edges: Vec::new(),
            })),
            calls: Arc::new(AtomicU64::new(0)),
            register_calls: Arc::new(AtomicU64::new(0)),
            direct_register_leaf_calls: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn observe_profiler(&self, profiler: &Profiler) {
        self.state
            .lock()
            .expect("analysis state poisoned")
            .live_profiler = Some(Arc::downgrade(&profiler.shared()));
    }

    pub fn enter(&self, function: &str) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut published = self.state.lock().expect("analysis state poisoned");
        let parent = published.view.stack.last().cloned();
        if let Some(parent) = parent {
            published.edges.push((parent, function.to_string()));
        }
        let state = &mut published.view;
        state.stack.push(function.to_string());
        state.status = "running".to_string();
        state.touch();
    }

    pub(crate) fn register_call(&self) {
        self.register_calls.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn direct_register_leaf_call(&self) {
        self.direct_register_leaf_calls
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn exit(&self) {
        let mut published = self.state.lock().expect("analysis state poisoned");
        let state = &mut published.view;
        state.stack.pop();
        state.touch();
    }

    pub fn set_heap(&self, live_slots: usize) {
        let mut published = self.state.lock().expect("analysis state poisoned");
        let state = &mut published.view;
        state.live_slots = live_slots;
        state.touch();
    }

    pub fn finish(
        &self,
        status: &str,
        exit_code: Option<i64>,
        error: Option<String>,
        error_detail: Option<String>,
        elapsed_ms: f64,
        profile: Vec<ProfileEntry>,
    ) {
        let profile = Arc::new(profile);
        let mut published = self.state.lock().expect("analysis state poisoned");
        published.live_profiler = None;
        // Call-tree edges are structural (not a live stack) and survive finish
        // alongside the frozen profile so a terminal report can rebuild the tree.
        let retired = published.finished_profile.replace(profile);
        let state = &mut published.view;
        state.status = status.to_string();
        state.stack.clear();
        state.live_slots = crate::value::heap_live_count();
        state.exit_code = exit_code;
        state.error = error;
        state.error_detail = error_detail;
        state.elapsed_ms = elapsed_ms;
        state.calls = self.calls.load(Ordering::Relaxed);
        state.register_calls = self.register_calls.load(Ordering::Relaxed);
        state.direct_register_leaf_calls = self.direct_register_leaf_calls.load(Ordering::Relaxed);
        state.touch();
        drop(published);
        drop(retired);
    }

    pub fn snapshot(&self) -> AnalysisState {
        let (mut state, live, mut frozen, mut edges) = {
            let published = self.state.lock().expect("analysis state poisoned");
            (
                published.view.clone(),
                published.active_profiler(),
                published.finished_profile.clone(),
                published.edges.clone(),
            )
        };
        edges.sort();
        edges.dedup();
        if let Some(source) = live {
            // Do not hold the analysis mutex while reading/sorting profiler rows.
            let report = Profiler::report_shared(&source);
            let replacement = {
                let published = self.state.lock().expect("analysis state poisoned");
                let current = published
                    .active_profiler()
                    .is_some_and(|active| Arc::ptr_eq(&source, &active));
                (!current).then(|| (published.view.clone(), published.finished_profile.clone()))
            };
            if let Some((view, finished)) = replacement {
                // A finish or replacement owns the new view. Never publish old live rows.
                state = view;
                frozen = finished;
            } else {
                state.profile = report;
            }
        }
        if state.status != "running" {
            state.profile = frozen.as_deref().cloned().unwrap_or_default();
        }
        state.calls = self.calls.load(Ordering::Relaxed);
        state.register_calls = self.register_calls.load(Ordering::Relaxed);
        state.direct_register_leaf_calls = self.direct_register_leaf_calls.load(Ordering::Relaxed);
        state.edges = edges;
        state.allocations = crate::value::heap_alloc_count();
        state
    }

    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }
}
