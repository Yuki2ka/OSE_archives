//! End-to-end test for the GUI + system stress scenario.
//!
//! Drives the same `start_stress_test` / `stress_tick` methods the GUI uses,
//! on every backend, and verifies (a) the scenario completes, (b) the final
//! document matches the reference model exactly, and (c) wall time is > 0.

use singletext_core::app::SingleTextApp;
use singletext_core::backend::BackendKind;
use std::time::Instant;

fn run_stress(kind: BackendKind) -> (bool, String, f64) {
	let mut app = SingleTextApp::new("");
	app.switch_backend(kind);
	app.start_stress_test(1);

	let mut guard = 0usize;
	while app.stress_running && guard < 2_000_000 {
		app.stress_tick(Instant::now());
		guard += 1;
	}

	let total = app.stress_total_ms;
	let out = app.bench_output.clone();
	let visible_blocks = app.backend.scan().len();
	assert_eq!(
		visible_blocks, 8,
		"backend {:?} left the wrong number of visible stress blocks:\n{}",
		kind, out
	);
	let ok = out.contains("✓ PASS") && !out.contains("✗ FAIL");
	(ok, out, total)
}

#[test]
fn stress_runs_on_all_backends() {
	// All three backends (MessageStore, PieceTable, SyncPump/slot) must match
	// the reference model exactly and report a positive wall time. The slot
	// backend now handles message-first streaming correctly (see the
	// slot_backend message/structure fix).
	for kind in [
		BackendKind::MessageStore,
		BackendKind::PieceTable,
		BackendKind::SyncPump,
	] {
		let (ok, out, total) = run_stress(kind);
		assert!(ok, "backend {:?} correctness FAILED:\n{}", kind, out);
		assert!(total > 0.0, "backend {:?} reported no wall time", kind);
	}
}

#[test]
fn stress_repeated_runs_do_not_crash() {
	// Regression: running the stress scenario twice on the same app/backend used
	// to panic with "unknown message id" on the second run (message ids were
	// reused from the previous document across a full Load). Both runs must
	// complete with correctness PASS.
	for kind in [BackendKind::MessageStore, BackendKind::PieceTable] {
		let mut app = SingleTextApp::new("");
		app.switch_backend(kind);
		for run in 0..2 {
			app.start_stress_test(2);
			let mut guard = 0usize;
			while app.stress_running && guard < 3_000_000 {
				app.stress_tick(Instant::now());
				guard += 1;
			}
			assert!(
				app.bench_output.contains("✓ PASS"),
				"{:?} run {} correctness FAILED:\n{}",
				kind,
				run + 1,
				app.bench_output
			);
		}
	}
}

#[test]
fn stress_larger_scale_completes() {
	let mut app = SingleTextApp::new("");
	app.start_stress_test(3);
	let mut guard = 0usize;
	while app.stress_running && guard < 5_000_000 {
		app.stress_tick(Instant::now());
		guard += 1;
	}
	assert!(app.bench_output.contains("✓ PASS"), "scale-3 stress failed:\n{}", app.bench_output);
	assert!(app.stress_total_ms > 0.0);
}
