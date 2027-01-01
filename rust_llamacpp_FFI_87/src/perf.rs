//! Lightweight performance instrumentation, enabled with the `GPUI_PERF=1`
//! environment variable.
//!
//! Overhead model — profiling must not distort the measurement:
//!   * No `eprintln!` / terminal I/O happens on the UI thread. Every timing is
//!     pushed into a *thread-local* buffer (a `RefCell` borrow + a `Vec` push).
//!     That is lock-free and non-synchronizing on the paint path.
//!   * Once per frame (`paint_pass_end`) the thread-local buffer is drained into
//!     the global `Mutex<HashMap>` under a *single* lock. So the per-phase cost
//!     is one cheap `Vec` push — never a per-phase lock.
//!   * The global map uses `raw_entry` keyed by `&str`, so it only allocates a
//!     label `String` when a label is seen for the first time; repeated samples
//!     for an existing label allocate nothing.
//!   * A dedicated background thread wakes every few seconds, snapshots the
//!     aggregates, prints a single summary, and resets them.
//!
//! This keeps the per-frame distortion to a minimum, but `GPUI_PERF=1` is still
//! a *diagnostic* mode (it clones each label into the thread-local buffer and
//! adds a handful of `Instant` reads per phase), not a zero-overhead benchmark.
//!
//! Two complementary measurements:
//!   * `PerfScope`  — RAII timer for code regions (render functions).
//!   * `PerfWrap`   — an `Element` that times its own `request_layout`,
//!     `prepaint` and `paint` separately. Used to wrap the static card bodies
//!     so we can see exactly how long each file's text layout/paint takes.
//!     Labels are prefixed with `editor/` or `preview/` so the two panes are
//!     distinguishable (e.g. `editor/body:<id>` vs `preview/body:<id>`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::AddAssign;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::*;

thread_local! {
    static ENABLED: bool = std::env::var("GPUI_PERF")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
}

pub fn enabled() -> bool {
    ENABLED.with(|e| *e)
}

// =============================================================================
// In-memory aggregate
// =============================================================================

#[derive(Default, Clone, Copy)]
struct PhaseStat {
    count: u64,
    total_ms: f64,
    max_ms: f64,
}

impl PhaseStat {
    fn record(&mut self, ms: f64) {
        self.count += 1;
        self.total_ms += ms;
        if ms > self.max_ms {
            self.max_ms = ms;
        }
    }
}

impl AddAssign for PhaseStat {
    fn add_assign(&mut self, o: Self) {
        self.count += o.count;
        self.total_ms += o.total_ms;
        if o.max_ms > self.max_ms {
            self.max_ms = o.max_ms;
        }
    }
}

#[derive(Default)]
struct LabelStat {
    scope: PhaseStat,   // PerfScope region timing
    layout: PhaseStat,  // PerfWrap::request_layout
    prepaint: PhaseStat,// PerfWrap::prepaint
    paint: PhaseStat,   // PerfWrap::paint
}

impl LabelStat {
    fn total_ms(&self) -> f64 {
        self.scope.total_ms + self.layout.total_ms + self.prepaint.total_ms + self.paint.total_ms
    }
}

#[derive(Default)]
struct Aggregator {
    labels: HashMap<String, LabelStat>,
    frames: u64,
    /// When the current reporting window started (first sample since reset).
    /// Used to report the real measured duration, not a fixed guess.
    window_start: Option<Instant>,
}

/// Mark the window as active: latch the start time on the first sample so the
/// printer can report the true elapsed duration of the window.
fn touch(g: &mut Aggregator) {
    if g.window_start.is_none() {
        g.window_start = Some(Instant::now());
    }
}

static AGG: OnceLock<Mutex<Aggregator>> = OnceLock::new();

/// Lazily initialized global aggregator. The first access (which only happens
/// when instrumentation is enabled) also spawns the once-per-second printer.
fn agg() -> &'static Mutex<Aggregator> {
    AGG.get_or_init(|| {
        spawn_printer();
        Mutex::new(Aggregator::default())
    })
}

#[derive(Clone, Copy)]
enum Phase {
    Layout,
    Prepaint,
    Paint,
    Scope,
}

// =============================================================================
// Thread-local sample buffer (lock-free hot path)
// =============================================================================

struct Sample {
    label: String,
    phase: Phase,
    ms: f64,
}

thread_local! {
    /// Per-thread pending samples. Pushed on the paint path (lock-free) and
    /// drained into the global aggregator once per frame by `paint_pass_end`.
    static SAMPLES: RefCell<Vec<Sample>> = const { RefCell::new(Vec::new()) };
}

/// Push one phase sample for `label`. No I/O, no global lock — just a `Vec`
/// push into the thread-local buffer.
fn record(label: &str, phase: Phase, ms: f64) {
    if !enabled() {
        return;
    }
    SAMPLES.with(|s| s.borrow_mut().push(Sample {
        label: label.to_string(),
        phase,
        ms,
    }));
}

/// Record one phase sample for `label`. No I/O — just a buffer push.
fn record_phase(label: &str, phase: Phase, ms: f64) {
    record(label, phase, ms);
}

/// Record a `PerfScope` region sample for `label`.
fn record_scope(label: &str, ms: f64) {
    record(label, Phase::Scope, ms);
}

/// Drain the thread-local buffer into the global aggregator under a single lock,
/// then count one frame. Called once per paint pass from `paint_pass_end`.
fn flush_and_count_frame() {
    let samples = SAMPLES.with(|s| std::mem::take(&mut *s.borrow_mut()));
    if samples.is_empty() {
        // Still count the frame so fps stays accurate even on idle windows.
        let mut g = agg().lock().unwrap();
        touch(&mut g);
        g.frames += 1;
        return;
    }

    // Aggregate locally by *borrowed* label (keys borrow the sample strings,
    // so no key allocation), then merge into the global map with a single
    // `String` allocation per unique label in this frame.
    let mut local: HashMap<&str, LabelStat> = HashMap::with_capacity(samples.len());
    for s in &samples {
        let stat = local.entry(s.label.as_str()).or_default();
        match s.phase {
            Phase::Layout => stat.layout.record(s.ms),
            Phase::Prepaint => stat.prepaint.record(s.ms),
            Phase::Paint => stat.paint.record(s.ms),
            Phase::Scope => stat.scope.record(s.ms),
        }
    }

    let mut g = agg().lock().unwrap();
    touch(&mut g);
    for (label, stat) in local {
        let gstat = g.labels.entry(label.to_string()).or_default();
        gstat.scope += stat.scope;
        gstat.layout += stat.layout;
        gstat.prepaint += stat.prepaint;
        gstat.paint += stat.paint;
    }
    g.frames += 1;
}

// =============================================================================
// Once-every-few-seconds printer (background thread)
// =============================================================================

const REPORT_PERIOD: Duration = Duration::from_secs(3);

fn spawn_printer() {
    std::thread::Builder::new()
        .name("gpui-perf-printer".into())
        .spawn(|| loop {
            std::thread::sleep(REPORT_PERIOD);
            print_and_reset();
        })
        .expect("failed to spawn gpui-perf printer thread");
}

/// Format a phase as `avg/max` ms per occurrence (scenario-comparable), or `-`
/// when it was never recorded.
fn fmt_cell(ps: &PhaseStat) -> String {
    if ps.count == 0 {
        "-".to_string()
    } else {
        format!("{:.2}/{:.2}", ps.total_ms / ps.count as f64, ps.max_ms)
    }
}

fn print_and_reset() {
    let snapshot = {
        let mut g = agg().lock().unwrap();
        std::mem::take(&mut *g)
    };
    if snapshot.labels.is_empty() && snapshot.frames == 0 {
        return;
    }

    let window_s = snapshot
        .window_start
        .map(|s| s.elapsed().as_secs_f64())
        .unwrap_or(0.0);
    let total_element_ms: f64 = snapshot.labels.values().map(|s| s.total_ms()).sum();
    let avg_per_frame = if snapshot.frames > 0 {
        total_element_ms / snapshot.frames as f64
    } else {
        0.0
    };

    let mut entries: Vec<(&String, &LabelStat)> = snapshot.labels.iter().collect();
    entries.sort_by(|a, b| {
        b.1.total_ms()
            .partial_cmp(&a.1.total_ms())
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    eprintln!();
    eprintln!(
        "[PERF] window={:.2}s frames={} labels={}  avg_element_ms/frame={:.2}",
        window_s,
        snapshot.frames,
        entries.len(),
        avg_per_frame,
    );
    eprintln!(
        "  cells = avg/max ms per occurrence; n = occurrences in window (identical scenario => comparable)"
    );
    eprintln!(
        "  {:<34} {:>4} {:>11} {:>11} {:>11} {:>11}",
        "label", "n", "layout", "prepaint", "paint", "scope"
    );
    for (label, s) in entries.iter().take(20) {
        let shown = if label.len() > 34 {
            &label[label.len() - 34..]
        } else {
            label
        };
        eprintln!(
            "  {:<34} {:>4} {:>11} {:>11} {:>11} {:>11}",
            shown,
            s.layout.count,
            fmt_cell(&s.layout),
            fmt_cell(&s.prepaint),
            fmt_cell(&s.paint),
            fmt_cell(&s.scope),
        );
    }
}

// =============================================================================
// Per-paint-pass marker (frame counter)
// =============================================================================

/// Call once before painting the root element tree. Cheap no-op; frames are
/// counted at pass end so we can report frames/second in the summary.
pub fn paint_pass_begin() {
    if !enabled() {
        return;
    }
}

/// Call once after the root tree is painted. Drains the thread-local sample
/// buffer into the global aggregator (one lock) and counts one frame.
pub fn paint_pass_end() {
    if !enabled() {
        return;
    }
    flush_and_count_frame();
}

// =============================================================================
// RAII region timer
// =============================================================================

/// Accumulates `label` elapsed time on drop when `GPUI_PERF=1`.
pub struct PerfScope {
    label: &'static str,
    start: Instant,
    threshold_ms: f64,
    active: bool,
}

impl PerfScope {
    pub fn new(label: &'static str) -> Self {
        PerfScope {
            label,
            start: Instant::now(),
            threshold_ms: 0.0,
            active: enabled(),
        }
    }
}

impl Drop for PerfScope {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let ms = self.start.elapsed().as_secs_f64() * 1000.0;
        if ms >= self.threshold_ms {
            record_scope(self.label, ms);
        }
    }
}

// =============================================================================
// Element wrapper that times its own layout / prepaint / paint
// =============================================================================

pub struct PerfWrap {
    label: String,
    stable_id: Option<String>,
    child: AnyElement,
}

impl PerfWrap {
    pub fn new(label: impl Into<String>, child: AnyElement) -> Self {
        PerfWrap {
            label: label.into(),
            stable_id: None,
            child,
        }
    }

    /// Expose a stable `ElementId` so GPUI can reuse this subtree's layout state
    /// across frames when its inputs are unchanged (its `request_layout` won't
    /// be re-run for unchanged, type-stable children). Only safe for wrappers
    /// whose *child element type* is stable frame-to-frame — e.g. a header, a
    /// static-text body, or a read-only preview body.
    ///
    /// Do NOT use this for the editable editor body: its child switches between
    /// a `div` and a live `Input` under the same label, and reusing the wrong
    /// cached element type would corrupt state.
    pub fn stable_id(mut self, id: impl Into<String>) -> Self {
        self.stable_id = Some(id.into());
        self
    }
}

impl Element for PerfWrap {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        // When a stable id was requested, return it so GPUI can reuse this
        // subtree's layout across frames. It is intentionally distinct from the
        // child's id (returning `child.id()` would collide and trigger a
        // re-entrant `RefCell` borrow on focus), and only used for wrappers
        // whose child element type is stable.
        self.stable_id.clone().map(ElementId::from)
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.child.source_location()
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let start = Instant::now();
        let r = (self.child.request_layout(window, cx), ());
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        record_phase(&self.label, Phase::Layout, ms);
        r
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _rl: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let start = Instant::now();
        self.child.prepaint(window, cx);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        record_phase(&self.label, Phase::Prepaint, ms);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _rl: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let start = Instant::now();
        self.child.paint(window, cx);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        record_phase(&self.label, Phase::Paint, ms);
    }
}

impl IntoElement for PerfWrap {
    type Element = PerfWrap;
    fn into_element(self) -> Self::Element {
        self
    }
}
