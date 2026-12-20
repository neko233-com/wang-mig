use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// One profiled function: call count and inclusive wall time, plus the
/// checked module and source range the declaration lives in (zero when the
/// recorder did not supply attribution).
#[derive(Clone, Debug)]
pub struct ProfileEntry {
    pub name: String,
    pub calls: u64,
    pub total: Duration,
    pub module: usize,
    pub start: u32,
    pub end: u32,
}

/// Aggregated samples shared by a profiled VM and its admitted worker jobs.
#[derive(Debug)]
struct SharedInner {
    started: Instant,
    entries: HashMap<String, ProfileEntry>,
    samples: u64,
    /// Per-tag sample counts. Tag is `main` for the entry VM and
    /// `worker-<index>` for scheduler worker threads.
    worker_samples: HashMap<String, u64>,
}

impl SharedInner {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            entries: HashMap::new(),
            samples: 0,
            worker_samples: HashMap::new(),
        }
    }

    fn commit(
        &mut self,
        tag: &str,
        name: &str,
        elapsed: Duration,
        module: usize,
        start: u32,
        end: u32,
    ) {
        self.samples += 1;
        *self.worker_samples.entry(tag.to_string()).or_insert(0) += 1;
        let entry = self.entries.entry(name.to_string()).or_insert_with(|| ProfileEntry {
            name: name.to_string(),
            calls: 0,
            total: Duration::ZERO,
            module,
            start,
            end,
        });
        entry.calls += 1;
        entry.total += elapsed;
    }
}

/// Shared sink state. Counters used by the sampling gate are lock-free
/// atomics so skipped invocations never take the report mutex.
#[derive(Debug)]
pub struct SharedProfilerState {
    inner: Mutex<SharedInner>,
    seq: AtomicU64,
    skipped: AtomicU64,
    /// f64 bit-cast; set once before concurrent recording starts.
    sample_rate: AtomicU64,
}

impl SharedProfilerState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(SharedInner::new()),
            seq: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            sample_rate: AtomicU64::new(1.0f64.to_bits()),
        }
    }

    fn rate(&self) -> f64 {
        f64::from_bits(self.sample_rate.load(Ordering::Relaxed))
    }

    /// Sampling gate, lock-free. Returns true when this invocation must be
    /// committed to the report. Skipped calls never take the report lock.
    fn should_keep(&self) -> bool {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let rate = self.rate();
        if rate < 1.0 {
            let every = (1.0 / rate.max(f64::MIN_POSITIVE)).ceil() as u64;
            if every > 1 && seq % every != 1 {
                self.skipped.fetch_add(1, Ordering::Relaxed);
                return false;
            }
        }
        true
    }
}

/// Thread-safe handle to the aggregated profiler state.
pub type SharedProfiler = Arc<SharedProfilerState>;

static GLOBAL: Mutex<Option<SharedProfiler>> = Mutex::new(None);

/// Install a fresh process-level sink for explicit low-level consumers.
///
/// VM profiling uses a separate run-owned sink instead of consulting this global.
pub fn activate_global() -> SharedProfiler {
    let shared = Arc::new(SharedProfilerState::new());
    let mut guard = GLOBAL.lock().expect("profiler global poisoned");
    *guard = Some(shared.clone());
    shared
}

/// Current process-level shared sink, if profiling has been activated.
pub fn global() -> Option<SharedProfiler> {
    GLOBAL
        .lock()
        .expect("profiler global poisoned")
        .clone()
}

/// Whether a process-level shared sink is currently installed.
pub fn global_active() -> bool {
    GLOBAL.lock()
        .expect("profiler global poisoned")
        .is_some()
}

/// Lightweight instrumented function profiler for the interpreter.
///
/// It records inclusive time at every `Vm::invoke`, so recursive calls are
/// counted per invocation. It is deliberately allocation-light on the hot
/// path. When a scheduler worker attaches to a run's shared state, its samples
/// are merged into that run's report.
#[derive(Debug)]
pub struct Profiler {
    inner: SharedProfiler,
    tag: Arc<str>,
}

impl Default for Profiler {
    fn default() -> Self {
        Self::new()
    }
}

impl Profiler {
    /// Start a new isolated profile tagged `main`.
    pub fn new() -> Self {
        Self::with_tag("main")
    }

    pub(crate) fn with_tag(tag: impl Into<String>) -> Self {
        Self::attach(Arc::new(SharedProfilerState::new()), tag)
    }

    /// Attach to a supplied shared sink, tagged by VM role.
    pub fn attach(inner: SharedProfiler, tag: impl Into<String>) -> Self {
        Self {
            inner,
            tag: Arc::from(tag.into()),
        }
    }

    pub(crate) fn shared(&self) -> SharedProfiler {
        self.inner.clone()
    }

    pub(crate) fn begin_invocation(&self) -> (SharedProfiler, Arc<str>, Instant) {
        (self.shared(), self.tag.clone(), Instant::now())
    }

    pub fn record(&mut self, name: &str, elapsed: Duration) {
        if !self.inner.should_keep() {
            return;
        }
        let mut guard = self.inner.inner.lock().expect("profiler poisoned");
        guard.commit(&self.tag, name, elapsed, 0, 0, 0);
    }

    /// Record directly into a shared sink from a worker VM that has no owned
    /// `Profiler` instance. `module`/`start`/`end` attribute the declaration to
    /// its checked module and source range.
    pub fn record_shared(
        inner: &SharedProfiler,
        tag: &str,
        name: &str,
        elapsed: Duration,
        module: usize,
        start: u32,
        end: u32,
    ) {
        if !inner.should_keep() {
            return;
        }
        let mut guard = inner.inner.lock().expect("profiler poisoned");
        guard.commit(tag, name, elapsed, module, start, end);
    }

    /// Set the deterministic down-sampling rate on the shared sink.
    pub fn set_sample_rate(&self, rate: f64) {
        self.inner
            .sample_rate
            .store(rate.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// Invocations skipped by down-sampling since activation.
    pub fn skipped(&self) -> u64 {
        self.inner.skipped.load(Ordering::Relaxed)
    }

    pub fn elapsed(&self) -> Duration {
        self.inner
            .inner
            .lock()
            .expect("profiler poisoned")
            .started
            .elapsed()
    }

    pub fn samples(&self) -> u64 {
        self.inner.inner.lock().expect("profiler poisoned").samples
    }

    /// Number of distinct VM/worker tags that recorded at least one sample.
    pub fn workers(&self) -> usize {
        self.inner
            .inner
            .lock()
            .expect("profiler poisoned")
            .worker_samples
            .len()
    }

    /// Per-tag sample counts (`main`, `worker-0`, ...).
    pub fn worker_samples(&self) -> HashMap<String, u64> {
        self.inner
            .inner
            .lock()
            .expect("profiler poisoned")
            .worker_samples
            .clone()
    }

    /// Entries sorted by inclusive time, longest first, then by call count.
    pub fn report(&self) -> Vec<ProfileEntry> {
        Self::report_shared(&self.inner)
    }

    pub(crate) fn report_shared(source: &SharedProfiler) -> Vec<ProfileEntry> {
        let mut entries: Vec<_> = source
            .inner
            .lock()
            .expect("profiler poisoned")
            .entries
            .values()
            .cloned()
            .collect();
        entries.sort_by(|a, b| {
            b.total
                .cmp(&a.total)
                .then_with(|| b.calls.cmp(&a.calls))
                .then_with(|| a.name.cmp(&b.name))
        });
        entries
    }
}

// ---------------------------------------------------------------------------
// OpenTelemetry-style event bridge (core side).
//
// Lightweight in-memory event interface: span start/end, counter increments
// and histogram observations. The sink is disabled by default; when disabled
// every recording call is a single relaxed atomic load and does no allocation.
// Network export: `export_http` opens a bare TCP HTTP/1.1 connection and POSTs
// the OTLP/JSON payload to `/v1/metrics` and `/v1/traces` (native only; no
// batch, retry, TLS or gRPC). The payload shape matches the `wang-otel`
// library (`otlp_json`).

#[derive(Clone, Debug, Default)]
pub struct OtelSpan {
    pub name: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub status: String,
    pub attrs: Vec<(String, String)>,
}

impl OtelSpan {
    fn duration_ms(&self) -> i64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

#[derive(Debug, Default)]
struct OtelInner {
    spans: Vec<OtelSpan>,
    counters: HashMap<String, i64>,
    counter_labels: HashMap<String, Vec<(String, String)>>,
    histograms: HashMap<String, Vec<f64>>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// In-memory OTel event sink. Clonable: VMs and worker threads share the same
/// inner state behind a mutex.
#[derive(Clone, Debug)]
pub struct OtelSink {
    inner: Arc<Mutex<OtelInner>>,
    enabled: Arc<AtomicBool>,
}

impl Default for OtelSink {
    fn default() -> Self {
        Self::new()
    }
}

impl OtelSink {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(OtelInner::default())),
            enabled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn enable(&self) {
        self.enabled.store(true, Ordering::Relaxed);
        OTEL_ON.store(true, Ordering::Relaxed);
    }

    pub fn disable(&self) {
        self.enabled.store(false, Ordering::Relaxed);
        OTEL_ON.store(false, Ordering::Relaxed);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Start a span. Returns its index, or `usize::MAX` when the sink is
    /// disabled.
    pub fn span_start(&self, name: &str, attrs: Vec<(String, String)>) -> usize {
        if !self.is_enabled() {
            return usize::MAX;
        }
        let mut inner = self.inner.lock().expect("otel sink poisoned");
        let index = inner.spans.len();
        inner.spans.push(OtelSpan {
            name: name.to_string(),
            start_ms: now_ms(),
            end_ms: 0,
            status: "unset".to_string(),
            attrs,
        });
        index
    }

    pub fn span_end(&self, index: usize, status: &str) {
        if !self.is_enabled() || index == usize::MAX {
            return;
        }
        let mut inner = self.inner.lock().expect("otel sink poisoned");
        if let Some(span) = inner.spans.get_mut(index) {
            span.end_ms = now_ms();
            span.status = status.to_string();
        }
    }

    pub fn counter_inc(&self, name: &str, value: i64, labels: Vec<(String, String)>) {
        if !self.is_enabled() {
            return;
        }
        let mut inner = self.inner.lock().expect("otel sink poisoned");
        *inner.counters.entry(name.to_string()).or_insert(0) += value;
        if !labels.is_empty() {
            inner
                .counter_labels
                .entry(name.to_string())
                .or_insert(labels);
        }
    }

    pub fn histogram_record(&self, name: &str, value: f64) {
        if !self.is_enabled() {
            return;
        }
        let mut inner = self.inner.lock().expect("otel sink poisoned");
        inner
            .histograms
            .entry(name.to_string())
            .or_default()
            .push(value);
    }

    /// Serialize collected metrics into the OTLP/JSON metrics payload array.
    pub fn metrics_json(&self) -> String {
        let inner = self.inner.lock().expect("otel sink poisoned");
        let mut metrics = Vec::new();
        for (name, value) in &inner.counters {
            let mut entry = json!({
                "name": name,
                "type": "counter",
                "value": value,
            });
            if let Some(labels) = inner.counter_labels.get(name) {
                let map: serde_json::Map<String, Value> = labels
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect();
                entry["labels"] = Value::Object(map);
            }
            metrics.push(entry);
        }
        for (name, observations) in &inner.histograms {
            let count = observations.len();
            let sum: f64 = observations.iter().copied().sum();
            let min = observations.iter().copied().fold(f64::INFINITY, f64::min);
            let max = observations.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            metrics.push(json!({
                "name": name,
                "type": "histogram",
                "value": {
                    "count": count,
                    "sum": sum,
                    "min": if count == 0 { 0.0 } else { min },
                    "max": if count == 0 { 0.0 } else { max },
                },
            }));
        }
        serde_json::to_string(&metrics).unwrap_or_else(|_| "[]".to_string())
    }

    /// Serialize collected spans into the OTLP/JSON traces payload array.
    pub fn spans_json(&self) -> String {
        let inner = self.inner.lock().expect("otel sink poisoned");
        let spans: Vec<Value> = inner
            .spans
            .iter()
            .map(|span| {
                let attrs: serde_json::Map<String, Value> = span
                    .attrs
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect();
                json!({
                    "name": span.name,
                    "start_ms": span.start_ms,
                    "end_ms": span.end_ms,
                    "duration_ms": span.duration_ms(),
                    "status": span.status,
                    "attrs": Value::Object(attrs),
                })
            })
            .collect();
        serde_json::to_string(&spans).unwrap_or_else(|_| "[]".to_string())
    }

    /// Serialize the full document (`resource`, `metrics[]`, `spans[]`) for
    /// inspection / debug dumps.
    pub fn export_json(&self) -> String {
        let metrics: Value =
            serde_json::from_str(&self.metrics_json()).unwrap_or(Value::Array(Vec::new()));
        let spans: Value =
            serde_json::from_str(&self.spans_json()).unwrap_or(Value::Array(Vec::new()));
        let doc = json!({
            "resource": { "service.name": "wang" },
            "metrics": metrics,
            "spans": spans,
        });
        serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".to_string())
    }

    /// Push collected signals to an OTLP collector over plain HTTP/1.1.
    ///
    /// Metrics go to `{endpoint}/v1/metrics`, spans to `{endpoint}/v1/traces`.
    /// Returns `(metrics_status, traces_status)` collector HTTP codes. There is
    /// no retry or batching; the caller drives collection.
    pub fn export_http(&self, endpoint: &str) -> Result<(u16, u16), String> {
        let metrics = self.metrics_json();
        let spans = self.spans_json();
        let metrics_status = post_json(endpoint, "/v1/metrics", &metrics)?;
        let traces_status = post_json(endpoint, "/v1/traces", &spans)?;
        Ok((metrics_status, traces_status))
    }
}

/// Parse `http://host:port[/base]` into host, port and base path.
fn parse_endpoint(endpoint: &str) -> Result<(String, u16, String), String> {
    let rest = endpoint
        .strip_prefix("http://")
        .ok_or_else(|| "only http:// OTLP endpoints are supported".to_string())?;
    let mut parts = rest.splitn(2, '/');
    let hostport = parts.next().unwrap_or("");
    let base_path = parts.next().unwrap_or("").to_string();
    if hostport.is_empty() {
        return Err("empty collector host".to_string());
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>().map_err(|_| format!("bad port in `{hostport}`"))?,
        ),
        None => (hostport.to_string(), 4318u16),
    };
    Ok((host, port, base_path))
}

/// POST one OTLP/JSON payload and return the collector status code.
fn post_json(endpoint: &str, path: &str, body: &str) -> Result<u16, String> {
    let (host, port, base_path) = parse_endpoint(endpoint)?;
    let addr = format!("{host}:{port}");
    let mut stream = std::net::TcpStream::connect(&addr)
        .map_err(|e| format!("connect {addr}: {e}"))?;
    let request = format!(
        "POST {base_path}{path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}",
        len = body.len(),
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("write request: {e}"))?;
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|e| format!("read response: {e}"))?;
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "collector returned an unparseable response".to_string())?;
    Ok(status)
}

static OTEL_GLOBAL: Mutex<Option<OtelSink>> = Mutex::new(None);
static OTEL_ON: AtomicBool = AtomicBool::new(false);

/// Fast-path flag: whether any OTel sink recording is active. Safe to call on
/// the hot path without taking the global sink lock.
pub fn otel_enabled() -> bool {
    OTEL_ON.load(Ordering::Relaxed)
}

/// Process-wide OTel sink. Created lazily; disabled until `enable()` is called.
pub fn otel_global() -> OtelSink {
    let mut guard = OTEL_GLOBAL.lock().expect("otel global poisoned");
    if guard.is_none() {
        *guard = Some(OtelSink::new());
    }
    guard.as_ref().cloned().expect("otel global installed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_sink_merges_tags() {
        let shared = activate_global();
        Profiler::record_shared(&shared, "main", "m0::main", Duration::from_micros(100), 0, 0, 0);
        Profiler::record_shared(&shared, "worker-0", "m0::worker", Duration::from_micros(50), 0, 0, 0);
        Profiler::record_shared(&shared, "worker-1", "m0::worker", Duration::from_micros(50), 0, 0, 0);
        let profiler = Profiler::attach(shared, "main");
        assert_eq!(profiler.samples(), 3);
        assert_eq!(profiler.workers(), 3);
        let worker = profiler
            .report()
            .into_iter()
            .find(|e| e.name.ends_with("::worker"))
            .expect("worker entry");
        assert_eq!(worker.calls, 2);
    }

    #[test]
    fn otel_sink_disabled_by_default() {
        let sink = OtelSink::new();
        sink.counter_inc("requests", 1, Vec::new());
        sink.histogram_record("latency", 1.5);
        let span = sink.span_start("op", Vec::new());
        assert_eq!(span, usize::MAX);
        let doc: Value = serde_json::from_str(&sink.export_json()).unwrap();
        assert!(doc["metrics"].as_array().unwrap().is_empty());
        assert!(doc["spans"].as_array().unwrap().is_empty());
    }

    #[test]
    fn otel_sink_exports_counter_and_span() {
        let sink = OtelSink::new();
        sink.enable();
        sink.counter_inc("requests", 3, vec![("route".to_string(), "/api".to_string())]);
        let index = sink.span_start("handle", vec![("worker".to_string(), "1".to_string())]);
        sink.span_end(index, "ok");
        let doc: Value = serde_json::from_str(&sink.export_json()).unwrap();
        assert_eq!(doc["resource"]["service.name"], "wang");
        let metric = &doc["metrics"][0];
        assert_eq!(metric["name"], "requests");
        assert_eq!(metric["type"], "counter");
        assert_eq!(metric["value"], 3);
        let span = &doc["spans"][0];
        assert_eq!(span["name"], "handle");
        assert_eq!(span["status"], "ok");
        assert!(span["duration_ms"].as_i64().unwrap() >= 0);
    }
}
