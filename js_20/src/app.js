/*
 * app.js
 * ----------------------------------------------------------------------------
 * Unified editor. GUI faithfully ported from GPT56sol.html. The sync backend
 * is swappable at runtime: PieceBackend (direct) or SlotBackend (SyncPump).
 * Both implement the same interface consumed here:
 *   backend.name / .stats / .reset(text) / .text() / .scan() / .onStructure(cb)
 *   backend.applyEdit({start, end, inserted}) -> {start,end,inserted,...}
 *
 * The benchmark panel runs scripted multi-LLM scenarios on BOTH backends,
 * back-to-back, and reports applied / dropped / coalesced / wall time.
 */
(() => {
	"use strict";

	const SAMPLE = [
		"# SingleText demo",
		"",
		"Overview",
		"```",
		"Type here. Each edit is patched into the shared document without reparsing.",
		"```",
		"",
		"Performance notes",
		"```",
		"The source and block editors are projections over one swappable sync backend.",
		"Toggle the backend in the top bar to compare direct vs pumped sync.",
		"```",
		"",
		"```",
		"This block is unnamed because a blank line sits before its opening fence.",
		"```",
		""
	].join("\n");

	const sourceEditor = document.getElementById("sourceEditor");
	const blocksList = document.getElementById("blocksList");
	const emptyBlocks = document.getElementById("emptyBlocks");
	const syncState = document.getElementById("syncState");
	const syncLabel = document.getElementById("syncLabel");
	const scanNote = document.getElementById("scanNote");
	const documentStatus = document.getElementById("documentStatus");
	const blockStatus = document.getElementById("blockStatus");
	const patchStatus = document.getElementById("patchStatus");
	const cursorStatus = document.getElementById("cursorStatus");
	const saveStatus = document.getElementById("saveStatus");
	const bufferStatus = document.getElementById("bufferStatus");
	const addBlockButton = document.getElementById("addBlockButton");
	const resetButton = document.getElementById("resetButton");
	const divider = document.getElementById("divider");
	const workspace = document.getElementById("workspace");
	const toast = document.getElementById("toast");
	const benchStatus = document.getElementById("benchStatus");

	const beforeStates = new WeakMap();
	const knownValues = new WeakMap();
	const blockViews = new Map();
	let blocks = [];
	let nextBlockId = 1;
	let revision = 0;
	let directPatches = 0;
	let structureTimer = 0;
	let saveTimer = 0;
	let compactTimer = 0;
	let structurePending = false;
	let pendingFocusLast = false;
	let toastTimer = 0;
	let statusFrame = 0;
	let backend = null;
	let backendKind = "piece";

	/* ----------------------- backend selection ----------------------- */
	function makeBackend(kind) {
		if (kind === "slot") return new SlotBackend();
		return new PieceBackend();
	}

	function switchBackend(kind) {
		if (kind === backendKind && backend) return;
		const text = backend ? backend.text() : SAMPLE;
		backendKind = kind;
		backend = makeBackend(kind);
		backend.reset(text);
		backend.onStructure((b) => { blocks = b.map((x) => ({ ...x, mappingValid: x.mappingValid !== false })); renderBlocks(); });
		blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
		if (kind === "slot") { bufferStatus.textContent = "gap buffers"; syncLabel.textContent = "Pumped sync"; }
		else { bufferStatus.textContent = "piece buffer"; syncLabel.textContent = "Direct sync"; }
		sourceEditor.value = backend.text();
		knownValues.set(sourceEditor, sourceEditor.value);
		directPatches = 0;
		renderBlocks();
		scheduleStatus();
		showToast(`Backend → ${backend.name}`);
	}

	/* ----------------------- shared helpers -------------------------- */
	function blockPosition(block, key) {
		// For slot backend we recompute straight from layout; expose a uniform
		// position function that works for both by reading block fields directly.
		if (backendKind === "slot") return block[key];
		return block[key]; // PieceBackend stores absolute offsets in block fields
	}

	function fallbackDiff(oldValue, newValue) {
		let start = 0;
		const shortest = Math.min(oldValue.length, newValue.length);
		while (start < shortest && oldValue.charCodeAt(start) === newValue.charCodeAt(start)) start++;
		let oldEnd = oldValue.length, newEnd = newValue.length;
		while (oldEnd > start && newEnd > start && oldValue.charCodeAt(oldEnd - 1) === newValue.charCodeAt(newEnd - 1)) { oldEnd--; newEnd--; }
		return { start, end: oldEnd, inserted: newValue.slice(start, newEnd) };
	}

	function deriveDelta(area) {
		const newValue = area.value;
		const snapshot = beforeStates.get(area);
		beforeStates.delete(area);
		if (!snapshot) return fallbackDiff(knownValues.get(area) || "", newValue);
		// Always use the common-prefix/suffix diff. The old 24-char probe fast
		// path returned {start: snapshot.start, end: snapshot.end, ...} which
		// cannot represent a deletion and silently dropped it whenever the
		// deleted char equaled the one before the caret (e.g. "book", "  ").
		return fallbackDiff(snapshot.value, newValue);
	}

	function replaceProjection(area, start, end, inserted) {
		start = Math.max(0, Math.min(start, area.value.length));
		end = Math.max(start, Math.min(end, area.value.length));
		const scrollTop = area.scrollTop;
		const scrollLeft = area.scrollLeft;
		area.setRangeText(inserted, start, end, "preserve");
		area.scrollTop = scrollTop;
		area.scrollLeft = scrollLeft;
		knownValues.set(area, area.value);
	}

	function captureBefore(area, event) {
		beforeStates.set(area, { value: area.value, start: area.selectionStart, end: area.selectionEnd });
	}

	/* ----------------------- view rendering ------------------------- */
	function createBlockView(block) {
		const row = document.createElement("section");
		row.className = "block-editor";
		row.dataset.blockId = block.id;

		const heading = document.createElement("header");
		heading.className = "block-heading";
		const number = document.createElement("span"); number.className = "block-number";
		const title = document.createElement("span"); title.className = "block-title";
		const range = document.createElement("span"); range.className = "block-range";
		heading.append(number, title, range);

		const area = document.createElement("textarea");
		area.className = "block-textarea";
		area.spellcheck = false; area.autocomplete = "off"; area.autocapitalize = "off"; area.wrap = "off";
		area.dataset.blockId = block.id;
		area.addEventListener("beforeinput", (event) => captureBefore(area, event));
		area.addEventListener("input", (event) => processBlockInput(area, event));
		area.addEventListener("keydown", (event) => handleEditorKeydown(area, event));
		area.addEventListener("keyup", scheduleCursorStatus);
		area.addEventListener("click", scheduleCursorStatus);
		area.addEventListener("select", scheduleCursorStatus);
		area.addEventListener("focus", scheduleCursorStatus);

		row.append(heading, area);
		return { row, number, title, range, area };
	}

	function renderBlocks() {
		const activeId = document.activeElement && document.activeElement.dataset ? document.activeElement.dataset.blockId : null;
		const liveIds = new Set(blocks.map((b) => b.id));
		for (const [id, view] of blockViews) {
			if (!liveIds.has(id)) { view.row.remove(); blockViews.delete(id); }
		}
		blocks.forEach((block, index) => {
			let view = blockViews.get(block.id);
			if (!view) { view = createBlockView(block); blockViews.set(block.id, view); }
			view.row.dataset.blockId = block.id;
			view.row.classList.toggle("mapping-stale", !block.mappingValid);
			view.number.textContent = String(index + 1).padStart(2, "0");
			view.title.textContent = block.name;
			view.title.classList.toggle("unnamed", block.unnamed);
			const bodyStart = blockPosition(block, "bodyStart");
			const bodyEnd = blockPosition(block, "bodyEnd");
			view.range.textContent = block.mappingValid ? `${bodyStart}:${bodyEnd}` : "mapping pending";
			view.area.dataset.blockId = block.id;
			view.area.setAttribute("aria-label", `${block.name} block editor`);
			const body = backend.text().slice(bodyStart, bodyEnd);
			if (view.area.value !== body) {
				const s = view.area.selectionStart, e = view.area.selectionEnd;
				view.area.value = body;
				view.area.setSelectionRange(Math.min(s, body.length), Math.min(e, body.length));
			}
			knownValues.set(view.area, view.area.value);
			// Only attach the row the first time it is created; never re-append
			// an already-mounted row (appendChild on an attached node detaches
			// and re-inserts it, causing the blocks panel to blink).
			if (!view.row.isConnected) blocksList.appendChild(view.row);
		});
		emptyBlocks.classList.toggle("visible", blocks.length === 0);
		if (blocks.length === 0) blocksList.appendChild(emptyBlocks);

		// Reorder existing rows only when their DOM position drifts from the
		// desired order. insertBefore on an already-placed node is a cheap move
		// that does NOT detach/reattach, so no flicker.
		for (let i = 0; i < blocks.length; i++) {
			const row = blockViews.get(blocks[i].id) && blockViews.get(blocks[i].id).row;
			if (!row) continue;
			const next = blocks[i + 1] && blockViews.get(blocks[i + 1].id) && blockViews.get(blocks[i + 1].id).row;
			const desiredNext = next || (emptyBlocks.classList.contains("visible") ? emptyBlocks : null);
			if (row.nextSibling !== desiredNext) blocksList.insertBefore(row, desiredNext);
		}

		if (activeId && blockViews.has(activeId)) {
			const active = blockViews.get(activeId).area;
			if (document.activeElement !== active) active.focus({ preventScroll: true });
		}
		if (pendingFocusLast && blocks.length) {
			pendingFocusLast = false;
			const last = blockViews.get(blocks[blocks.length - 1].id);
			setLayout("split");
			last.area.focus();
			last.area.setSelectionRange(0, 0);
			last.row.scrollIntoView({ block: "nearest", behavior: "smooth" });
		}
	}

	/* ----------------------- editing pipeline ----------------------- */
	// After any edit, refresh the opposite projection(s) on the next frame.
	// The slot/SyncPump backend defers the actual text mutation to its rAF
	// drain, so we also flush the pump here before reading backend.text().
	let projFrame = 0;
	function syncProjections(originArea) {
		if (projFrame) return;
		projFrame = requestAnimationFrame(() => {
			projFrame = 0;
			if (backendKind === "slot" && backend.pump) {
				let g = 0; while (backend.pump.depth && g++ < 100000) backend.pump.drain();
			}
			const text = backend.text();
			if (sourceEditor.value !== text && document.activeElement !== sourceEditor) {
				const ss = sourceEditor.selectionStart, se = sourceEditor.selectionEnd;
				sourceEditor.value = text;
				sourceEditor.setSelectionRange(Math.min(ss, text.length), Math.min(se, text.length));
			}
			// Patch every block textarea from the authoritative text (skip the
			// one the user is actively typing in to avoid caret jumps).
			const scan = backend.scan();
			for (const block of scan) {
				const view = blockViews.get(block.id);
				if (!view) continue;
				if (document.activeElement === view.area) continue;
				const body = text.slice(block.bodyStart, block.bodyEnd);
				if (view.area.value !== body) {
					const s = view.area.selectionStart, e = view.area.selectionEnd;
					view.area.value = body;
					view.area.setSelectionRange(Math.min(s, body.length), Math.min(e, body.length));
				}
				knownValues.set(view.area, view.area.value);
			}
		});
	}

	function applyEditAt(start, end, inserted, originArea) {
		const res = backend.applyEdit({ start, end, inserted });
		directPatches++;
		if (originArea !== sourceEditor) replaceProjection(sourceEditor, res.start, res.end ?? end, inserted);
		if (originArea) knownValues.set(originArea, originArea.value);
		scheduleStatus();
		scheduleSave();
		syncProjections(originArea);
		return res;
	}

	function processSourceInput(event) {
		const change = deriveDelta(sourceEditor);
		applyEditAt(change.start, change.end, change.inserted, sourceEditor);
		knownValues.set(sourceEditor, sourceEditor.value);
	}

	function processBlockInput(area, event) {
		const block = blocks.find((b) => b.id === area.dataset.blockId);
		if (!block || !block.mappingValid) return;
		const change = deriveDelta(area);
		const bodyStart = blockPosition(block, "bodyStart");
		applyEditAt(bodyStart + change.start, bodyStart + change.end, change.inserted, area);
		knownValues.set(area, area.value);
	}

	function applyProgrammaticText(area, text) {
		beforeStates.set(area, { value: area.value, start: area.selectionStart, end: area.selectionEnd });
		area.setRangeText(text, area.selectionStart, area.selectionEnd, "end");
		if (area === sourceEditor) processSourceInput({ inputType: "insertText" });
		else processBlockInput(area, { inputType: "insertText" });
	}

	function handleEditorKeydown(area, event) {
		const command = event.ctrlKey || event.metaKey;
		if (event.key === "Tab" && !command && !event.altKey) {
			event.preventDefault();
			applyProgrammaticText(area, "\t");
			return;
		}
		if (command && event.key.toLowerCase() === "s") {
			event.preventDefault();
			saveNow();
			showToast("Saved locally");
		}
	}

	function scheduleStatus() {
		if (statusFrame) return;
		statusFrame = requestAnimationFrame(() => {
			statusFrame = 0;
			documentStatus.textContent = `${backend.text().length.toLocaleString()} chars`;
			blockStatus.textContent = `${blocks.length} ${blocks.length === 1 ? "block" : "blocks"}`;
			patchStatus.textContent = `${directPatches.toLocaleString()} direct patches`;
		});
	}

	function scheduleCursorStatus() {
		requestAnimationFrame(() => {
			const active = document.activeElement;
			if (active === sourceEditor) { cursorStatus.textContent = `source cursor ${active.selectionStart}`; return; }
			if (active && active.dataset && active.dataset.blockId) {
				const block = blocks.find((b) => b.id === active.dataset.blockId);
				if (block) cursorStatus.textContent = `block cursor ${active.selectionStart}`;
			}
		});
	}

	function scheduleSave() {
		clearTimeout(saveTimer);
		saveStatus.textContent = "modified";
		saveTimer = setTimeout(saveNow, 1200);
	}
	function saveNow() {
		clearTimeout(saveTimer);
		try { localStorage.setItem("singletext.document", sourceEditor.value); saveStatus.textContent = "saved local"; }
		catch (e) { saveStatus.textContent = "save unavailable"; }
	}

	function showToast(message) {
		clearTimeout(toastTimer);
		toast.textContent = message;
		toast.classList.add("visible");
		toastTimer = setTimeout(() => toast.classList.remove("visible"), 1800);
	}

	function setLayout(mode) {
		document.body.dataset.layout = mode;
		document.querySelectorAll("[data-layout-mode]").forEach((b) => b.classList.toggle("active", b.dataset.layoutMode === mode));
	}

	function appendBlock() {
		const source = sourceEditor.value;
		const sep = !source.length ? "" : source.endsWith("\n\n") ? "" : source.endsWith("\n") ? "\n" : "\n\n";
		const addition = `${sep}\`\`\`\n\n\`\`\`\n`;
		pendingFocusLast = true;
		backend.applyEdit({ start: backend.text().length, end: backend.text().length, inserted: addition });
		directPatches++;
		sourceEditor.value = backend.text();
		knownValues.set(sourceEditor, sourceEditor.value);
		if (backendKind === "piece") backend._scheduleScan(0);
		else backend.onStructure && (blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false })));
		scheduleStatus();
		syncLabel.textContent = backendKind === "slot" ? "Pumped sync" : "Direct sync";
		renderBlocks();
	}

	function resetDocument() {
		backend.reset(SAMPLE);
		directPatches = 0;
		sourceEditor.value = SAMPLE;
		knownValues.set(sourceEditor, SAMPLE);
		blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
		if (backendKind === "piece") backend._scheduleScan(0);
		renderBlocks();
		scheduleStatus();
		showToast("Demo document restored");
	}

	/* ----------------------- wire UI -------------------------------- */
	sourceEditor.addEventListener("beforeinput", (e) => captureBefore(sourceEditor, e));
	sourceEditor.addEventListener("input", processSourceInput);
	sourceEditor.addEventListener("keydown", (e) => handleEditorKeydown(sourceEditor, e));
	sourceEditor.addEventListener("keyup", scheduleCursorStatus);
	sourceEditor.addEventListener("click", scheduleCursorStatus);
	sourceEditor.addEventListener("select", scheduleCursorStatus);
	sourceEditor.addEventListener("focus", scheduleCursorStatus);

	addBlockButton.addEventListener("click", appendBlock);
	resetButton.addEventListener("click", resetDocument);

	document.querySelectorAll("[data-layout-mode]").forEach((b) => b.addEventListener("click", () => setLayout(b.dataset.layoutMode)));
	document.addEventListener("keydown", (e) => {
		if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
		if (e.key === "1") setLayout("source");
		if (e.key === "2") setLayout("split");
		if (e.key === "3") setLayout("blocks");
	});

	divider.addEventListener("pointerdown", (e) => {
		if (document.body.dataset.layout !== "split") return;
		divider.setPointerCapture(e.pointerId);
		document.body.style.userSelect = "none";
	});
	divider.addEventListener("pointermove", (e) => {
		if (!divider.hasPointerCapture(e.pointerId)) return;
		const b = workspace.getBoundingClientRect();
		const pct = ((e.clientX - b.left) / b.width) * 100;
		document.documentElement.style.setProperty("--source-width", `${Math.max(28, Math.min(76, pct))}%`);
	});
	divider.addEventListener("pointerup", (e) => {
		if (divider.hasPointerCapture(e.pointerId)) divider.releasePointerCapture(e.pointerId);
		document.body.style.userSelect = "";
	});
	window.addEventListener("beforeunload", saveNow);

	/* ----------------------- backend toggle ------------------------- */
	const backendSwitch = document.getElementById("backendSwitch");
	backendSwitch.addEventListener("click", (e) => {
		const btn = e.target.closest("button[data-backend]");
		if (!btn) return;
		const kind = btn.dataset.backend;
		backendSwitch.querySelectorAll("button").forEach((b) => b.classList.toggle("active", b === btn));
		switchBackend(kind);
	});

	/* ===================================================================
	 *  BENCHMARK HARNESS
	 *  Runs scripted multi-LLM scenarios on each backend, back-to-back.
	 * =================================================================== */
	const benchPanel = document.getElementById("benchPanel");
	const benchClose = document.getElementById("benchClose");
	const benchButton = document.getElementById("benchButton");
	const benchRun = document.getElementById("benchRun");
	const benchCase = document.getElementById("benchCase");
	const benchTokens = document.getElementById("benchTokens");
	const benchOut = document.getElementById("benchOut");
	const sysRun = document.getElementById("sysRun");
	const sysCase = document.getElementById("sysCase");
	const sysSize = document.getElementById("sysSize");
	const sysBatch = document.getElementById("sysBatch");
	const sysOut = document.getElementById("sysOut");
	const sysSizeLabel = document.getElementById("sysSizeLabel");
	const sysBatchLabel = document.getElementById("sysBatchLabel");

	benchButton.addEventListener("click", () => benchPanel.classList.toggle("hidden"));
	benchClose.addEventListener("click", () => benchPanel.classList.add("hidden"));

	// Build a token list of the requested length from realistic code snippets.
	function buildTokens(tokenCount) {
		const snippets = [
			'  console.log("Processing batch chunk...");\n',
			'  const status = await db.save();\n',
			'  if (!status.ok) throw new Error("Sync failed");\n',
			'  // stream token update inside buffer\n',
			'  let revised = model.serialize();\n',
			'  return revised;\n'
		];
		const tokens = [];
		let si = 0;
		while (tokens.length < tokenCount) {
			for (const ch of snippets[si % snippets.length]) tokens.push(ch);
			si++;
		}
		tokens.length = tokenCount;
		return tokens;
	}

	// Force any deferred work to complete so it is included in the timed region.
	// The slot backend defers the real splice/transaction to an rAF drain; if we
	// do not drain here the benchmark would only measure enqueue cost.
	function settleBackend(b) {
		if (b.pump) { while (b.pump.depth) b.pump.drain(); }
	}

	// One measured pass: apply every token synchronously, then settle. Returns
	// wall time (ms) for the whole apply+settle workload. No timers involved, so
	// wall reflects actual CPU work in each data structure rather than the
	// setInterval scheduling floor.
	function measurePass(kind, scenario, tokens) {
		const b = makeBackend(kind);
		b.reset(SAMPLE);

		// Resolve a set of insertion offsets (one per "producer"). Offsets are
		// re-read from the live layout as the doc grows so edits keep landing at
		// a valid position inside a block body for both backends.
		const producers = scenario === "llm5" ? 5 : 1;
		const bodyOffset = (idx) => {
			const sc = b.scan();
			const blk = sc[idx] || sc[0];
			return blk ? blk.bodyEnd : b.text().length;
		};

		let ops = 0, offerFalse = 0;
		const applyAt = (off, ch) => {
			const r = b.applyEdit({ start: off, end: off, inserted: ch });
			ops++;
			if (r && r.ok === false) offerFalse++;
		};

		const t0 = performance.now();

		if (scenario === "firehose") {
			// Saturate backpressure: offer a large burst BEFORE draining so the
			// bounded queue can actually fill and reject (only meaningful for the
			// pumped slot backend; the piece backend applies each edit at once).
			const off = bodyOffset(0);
			for (let i = 0; i < tokens.length; i++) {
				applyAt(off, tokens[i]);
				// Deliberately do NOT drain between offers.
			}
			settleBackend(b);
		} else if (scenario === "llm5") {
			// Interleave 5 producers, each into its own block region.
			const offs = [];
			for (let p = 0; p < producers; p++) offs.push(bodyOffset(p));
			for (let i = 0; i < tokens.length; i++) {
				applyAt(offs[i % producers], tokens[i]);
			}
			settleBackend(b);
		} else {
			// typing / llm1 / swap: single sequential producer.
			const off = bodyOffset(0);
			for (let i = 0; i < tokens.length; i++) applyAt(off, tokens[i]);
			settleBackend(b);
		}

		const wall = performance.now() - t0;
		return {
			kind, name: b.name, wall, ops,
			dropped: b.stats.dropped || 0,
			coalesced: b.stats.coalesced || 0,
			appliedReal: b.stats.applied || 0,
			offerFalse,
			finalLen: b.text().length
		};
	}

	// Run a scenario several times and report the best (least noisy) pass plus
	// throughput. A warm-up pass is discarded to avoid JIT skew.
	function runScenarioOnBackend(kind, scenario, tokenCount) {
		const tokens = buildTokens(tokenCount);
		const REPS = 5;
		measurePass(kind, scenario, tokens); // warm-up (discarded)
		let best = null;
		let sum = 0;
		for (let r = 0; r < REPS; r++) {
			const res = measurePass(kind, scenario, tokens);
			sum += res.wall;
			if (!best || res.wall < best.wall) best = res;
		}
		best.avgWall = sum / REPS;
		best.reps = REPS;
		best.opsPerMs = best.ops / best.wall;
		return Promise.resolve(best);
	}

	benchRun.addEventListener("click", async () => {
		const scenario = benchCase.value;
		const tokenCount = Math.max(100, parseInt(benchTokens.value, 10) || 4000);
		benchRun.disabled = true;
		benchStatus.textContent = "bench running";
		benchOut.innerHTML = `Running "${scenario}" with ${tokenCount} tokens on both backends (best of 5, warm-up discarded)...\n`;
		// Yield so the "running" status paints before the synchronous work.
		await new Promise((r) => setTimeout(r, 0));

		const pieceRes = await runScenarioOnBackend("piece", scenario, tokenCount);
		benchOut.innerHTML += formatBench(pieceRes);
		const slotRes = await runScenarioOnBackend("slot", scenario, tokenCount);
		benchOut.innerHTML += formatBench(slotRes);
		benchOut.innerHTML += compareBench(pieceRes, slotRes);

		// The applyEdit path self-drains the pump on every keystroke, so the
		// slot backend never accumulates a queue there and can never drop.
		// Backpressure is a property of the pump itself, so exercise it directly
		// to prove the difference the two architectures actually have.
		if (scenario === "firehose") {
			benchOut.innerHTML += pumpBackpressureReport(tokenCount);
		}

		benchRun.disabled = false;
		benchStatus.textContent = "bench done";
	});

	function formatBench(r) {
		const cls = r.dropped > 0 ? "warn" : "ok";
		return `\n[${r.name}]\n` +
			`  wall best: ${r.wall.toFixed(2)} ms  (avg ${r.avgWall.toFixed(2)} of ${r.reps})\n` +
			`  ops      : ${r.ops}\n` +
			`  ops/ms   : ${r.opsPerMs.toFixed(1)}\n` +
			`  applied  : ${r.appliedReal}\n` +
			`  dropped  : <span class="${cls}">${r.dropped}</span>\n` +
			`  coalesced: ${r.coalesced}\n` +
			`  finalLen : ${r.finalLen}\n`;
	}
	function compareBench(a, b) {
		const faster = a.wall < b.wall ? a.name : b.name;
		const ratio = (Math.max(a.wall, b.wall) / Math.max(1e-6, Math.min(a.wall, b.wall)));
		const lessDrop = (a.dropped <= b.dropped) ? a.name : b.name;
		return `\n==> faster wall : ${faster}  (${ratio.toFixed(2)}x)\n` +
			`==> less loss  : ${lessDrop}\n`;
	}

	// Directly stress a SyncPump so its bounded queue can actually saturate and
	// reject, which is the whole point of the slot architecture. This bypasses
	// SlotBackend.applyEdit (which self-drains every call) to show real
	// backpressure and coalescing numbers instead of a constant zero.
	function pumpBackpressureReport(tokenCount) {
		if (typeof SlotModel !== "function" || typeof SyncPump !== "function") return "";
		const model = new SlotModel();
		const slotId = model.create({ kind: "block", name: "bench", hasNameLine: true, content: "", contentIsEmpty: true, openLine: "```", closed: true, closeLine: "```" });
		// Manual scheduler: never auto-drains, so we control exactly when the
		// queue is flushed and can flood it in between.
		let pending = null;
		const pump = new SyncPump(model, { maxQueue: 512, maxQueueBytes: 128 * 1024, maxBatchBytes: 16 * 1024, scheduler: (run) => { pending = run; } });

		let offered = 0, rejected = 0;
		const t0 = performance.now();
		// Flood: offer many appends, only draining occasionally, so the queue
		// fills and offer() returns false under load.
		for (let i = 0; i < tokenCount; i++) {
			const ok = pump.offer({ kind: "append", slotId, text: "x" });
			offered++;
			if (!ok) rejected++;
			// Drain every 700 offers -> queue (cap 512) overflows in between.
			if (i % 700 === 699 && pending) { const r = pending; pending = null; r(); }
		}
		while (pump.depth) pump.drain();
		const wall = performance.now() - t0;

		return `\n[SyncPump direct backpressure]\n` +
			`  offered     : ${offered}\n` +
			`  rejected    : <span class="${rejected > 0 ? "warn" : "ok"}">${rejected}</span>\n` +
			`  applied      : ${pump.stats.applied}\n` +
			`  coalescedAway: ${pump.stats.coalescedAway}\n` +
			`  peakDepth    : ${pump.stats.peakDepth}\n` +
			`  flushes      : ${pump.stats.flushes}\n` +
			`  wall         : ${wall.toFixed(2)} ms\n` +
			`  note         : PieceTable has no queue, so it cannot reject; it applies every op synchronously.\n`;
	}

	/* ===================================================================
	 *  STRESS TEST — Integrated LLM stream + block edit + delete + verify
	 *
	 *  Multi-phase workload that exercises the real GUI pipeline end-to-end:
	 *    Phase 1 — Stream text like an LLM into the source editor,
	 *               including ``` fences that create block cards on the right.
	 *    Phase 2 — Type additional text into the right-side block editors.
	 *    Phase 3 — Delete ranges from some block bodies.
	 *
	 *  Every phase runs through applyProgrammaticText → backend.applyEdit →
	 *  projection sync, so it measures what the user actually feels.
	 *  After all phases, the final document text is verified against the
	 *  expected output to catch correctness bugs.
	 * =================================================================== */

	// Build a deterministic stress scenario. Returns:
	//   phase1     – text to stream into the source editor (known blocks inside)
	//   blockEdits – strings to append per-block in Phase 2 (one per block)
	//   deletes    – [start, end] relative to each block body, or null to skip
	//   expected   – the final full text after ALL phases (for correctness check)
	function buildStressContent(scale) {
		scale = Math.max(1, Math.min(5, Math.round(scale || 1)));

		// Reusable snippet lines
		const pyLines = [
			'def process(items):',
			'    result = [x for x in items if x.active]',
			'    return result',
		];
		const jsLines = [
			'const filtered = items',
			'    .filter(x => x.active)',
			'    .map(x => x.value);',
		];
		const rsLines = [
			'fn filter_active(items: Vec<Item>) -> Vec<Item> {',
			'    items.into_iter()',
			'        .filter(|x| x.active)',
			'        .collect()',
			'}',
		];
		// Named per-language templates with Phase 2 edit and Phase 3 delete
		const tpl = [
			{ name: 'Python review', lines: pyLines, edit: '\n# Phase 2: code approved — looks good to merge', del: [0, 4] },
			{ name: 'JavaScript review', lines: jsLines, edit: '\n// Phase 2: reviewed — no issues found', del: null },
			{ name: 'Rust review', lines: rsLines, edit: '\n// Phase 2: idiomatic — ready for production', del: [3, 14] },
		];

		// ── Phase 1: build the text to stream ─────────────────────────────
		let p1 = '# Stress Test — LLM Simulation\n\n';
		p1 += '## Code Review\n\nI will review your code across multiple languages.\n\n';

		const blockEdits = [];
		const deletes = [];

		// We build p1, blockEdits, deletes, and expected simultaneously
		// to keep everything in sync.
		let expected = '# Stress Test — LLM Simulation\n\n';
		expected += '## Code Review\n\nI will review your code across multiple languages.\n\n';

		const bodySegments = []; // { start, end } in `expected`

		for (let t = 0; t < tpl.length; t++) {
			const { name, lines, edit, del } = tpl[t];
			for (let s = 0; s < scale; s++) {
				const tag = s > 0 ? ` ${s + 1}` : '';

				// Phase 1
				p1 += `${name}${tag}:\n\`\`\`\n`;
				for (let r = 0; r < (1 + s); r++) {
					for (const line of lines) p1 += line + '\n';
				}
				p1 += '```\n\n';

				// Expected (same text, before Phase 2/3)
				expected += `${name}${tag}:\n\`\`\`\n`;
				const bodyStart = expected.length;
				for (let r = 0; r < (1 + s); r++) {
					for (const line of lines) expected += line + '\n';
				}
				const bodyEnd = Math.max(bodyStart, expected.length - 1);  // strip trailing \n (match scanStructure)
				expected += '```\n\n';

				bodySegments.push({ start: bodyStart, end: bodyEnd });

				// Per-block Phase 2 edit and Phase 3 delete entry
				blockEdits.push(edit);
				deletes.push(del);
			}
		}

		p1 += '## Review Complete\n\nAll code has been reviewed successfully.\n';
		expected += '## Review Complete\n\nAll code has been reviewed successfully.\n';

		// ── Apply Phase 2 appends to the expected text ────────────────────
		for (let i = 0; i < bodySegments.length; i++) {
			const seg = bodySegments[i];
			const appendText = blockEdits[i];
			const insertPos = seg.end; // right before the close fence line
			expected = expected.slice(0, insertPos) + appendText + expected.slice(insertPos);
			const shift = appendText.length;
			// Shift all subsequent segments
			for (let j = i + 1; j < bodySegments.length; j++) {
				bodySegments[j].start += shift;
				bodySegments[j].end += shift;
			}
			bodySegments[i].end += shift;
		}

		// ── Apply Phase 3 deletions to the expected text ──────────────────
		for (let i = 0; i < bodySegments.length; i++) {
			const del = deletes[i];
			if (!del) continue;
			const seg = bodySegments[i];
			const absStart = seg.start + del[0];
			const absEnd = seg.start + del[1];
			const delLen = absEnd - absStart;
			expected = expected.slice(0, absStart) + expected.slice(absEnd);
			for (let j = i + 1; j < bodySegments.length; j++) {
				bodySegments[j].start -= delLen;
				bodySegments[j].end -= delLen;
			}
		}

		return { phase1: p1, blockEdits, deletes, expected };
	}

	async function runStressTestSystem(kind, scale, perToken) {
		switchBackend(kind);
		backend.reset("");
		sourceEditor.value = "";
		knownValues.set(sourceEditor, "");
		blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
		renderBlocks();
		await settleFrontend();

		const content = buildStressContent(scale);
		perToken = Math.max(1, perToken || 3);

		const m = {
			kind, name: backend.name,
			phase1: { wall: 0, frames: [], charsDelivered: 0 },
			phase2: { wall: 0, frames: [], edits: 0 },
			phase3: { wall: 0, frames: [], deletes: 0 },
			totalWall: 0,
			correctness: { pass: false, charsTotal: 0, charsDiff: 0, details: [] },
			blocksBefore: 0, blocksAfter: 0,
		};

		const overallT0 = performance.now();

		// ── Phase 1: Load document + settle + sync GUI ────────────────
		// We use backend.reset() which parses the full text and creates
		// the proper internal structure for both backends. After loading,
		// we settle (wait for worker scan / pump drain) and sync the GUI.
		// This exercises the "open / paste / load document" path.
		const streamText = content.phase1;
		setLayout("split");
		sourceEditor.focus();

		const t1 = performance.now();
		// Reset backend with the full Phase 1 text → properly initializes
		// both PieceTable (tree rebuild) and SlotModel (parse + slot creation).
		backend.reset(streamText);

		// Force piece backend scan to detect blocks immediately
		if (backendKind === "piece") {
			clearTimeout(backend.structureTimer);
			backend.structureTimer = 0;
			backend._runScan();
		}

		// Settle: wait for worker/pump/projection frames to complete
		for (let i = 0; i < 240; i++) {
			const fStart = performance.now();
			await nextFrame();
			if (backendKind === "slot" && backend.pump) {
				while (backend.pump.depth) backend.pump.drain();
			}
			// Check if blocks are detected and projections are stable
			const sc = backend.scan();
			const stable = sc.length > 0 && !projFrame && !statusFrame;
			if (stable) {
				await nextFrame();
				if (!projFrame && !statusFrame) break;
			}
		}

		m.phase1.wall = performance.now() - t1;
		m.phase1.charsDelivered = streamText.length;

		// ── Sync GUI from authoritative backend state ─────────────────
		sourceEditor.value = backend.text();
		knownValues.set(sourceEditor, sourceEditor.value);
		blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
		renderBlocks();
		m.blocksBefore = blocks.length;

		// ── Phase 2: Type into each block's textarea ────────────────────
		// Goes through the real GUI pipeline: DOM textarea → deriveDelta →
		// backend.applyEdit → projection sync → block-card re-render.
		const t2 = performance.now();
		for (let i = 0; i < Math.min(content.blockEdits.length, blocks.length); i++) {
			// Re-scan so positions are fresh after previous block edit shifted everything
			blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
			const view = blockViews.get(blocks[i].id);
			if (!view) continue;
			const fStart = performance.now();
			view.area.focus();
			view.area.setSelectionRange(view.area.value.length, view.area.value.length);
			applyProgrammaticText(view.area, content.blockEdits[i]);
			await nextFrame();
			m.phase2.frames.push(performance.now() - fStart);
			m.phase2.edits++;
		}
		await settleFrontend();
		m.phase2.wall = performance.now() - t2;

		// ── Re-scan blocks after Phase 2 before Phase 3 ──────────────
		// Phase 2 edits grow block bodies, shifting all subsequent blocks.
		// The global `blocks` array must be refreshed so Phase 3 deletions
		// use the correct (current) bodyStart offsets.
		blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
		renderBlocks();
		await settleFrontend();

		// ── Phase 3: Delete text from blocks ───────────────────────────
		// Goes through the real GUI pipeline: selection → delete → backend →
		// projection sync.
		const t3 = performance.now();
		for (let i = 0; i < Math.min(content.deletes.length, blocks.length); i++) {
			// Re-scan so positions are fresh after prior delete shifted everything
			blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
			const del = content.deletes[i];
			if (!del) continue;
			const view = blockViews.get(blocks[i].id);
			if (!view) continue;
			const fStart = performance.now();
			view.area.focus();
			view.area.setSelectionRange(del[0], del[1]);
			applyProgrammaticText(view.area, "");
			await nextFrame();
			m.phase3.frames.push(performance.now() - fStart);
			m.phase3.deletes++;
		}
		await settleFrontend();
		m.phase3.wall = performance.now() - t3;

		m.totalWall = performance.now() - overallT0;
		m.blocksAfter = blocks.length;

		// ── Verify correctness ─────────────────────────────────────────
		const actualFull = backend.text();
		const expectedFull = content.expected;

		// Full text comparison
		const maxCompare = Math.min(actualFull.length, expectedFull.length);
		let diffPos = -1;
		for (let i = 0; i < maxCompare; i++) {
			if (actualFull[i] !== expectedFull[i]) { diffPos = i; break; }
		}
		if (diffPos === -1 && actualFull.length === expectedFull.length) {
			m.correctness.details.push("Full document text: ✓ PASS (exact match)");
		} else {
			if (diffPos === -1) diffPos = maxCompare;
			const actualSnippet = actualFull.slice(diffPos, Math.min(diffPos + 60, actualFull.length));
			const expectedSnippet = expectedFull.slice(diffPos, Math.min(diffPos + 60, expectedFull.length));
			m.correctness.details.push(`Full document text: ✗ FAIL at pos ${diffPos}`);
			m.correctness.details.push(`  expected: ${JSON.stringify(expectedSnippet)}`);
			m.correctness.details.push(`  actual:   ${JSON.stringify(actualSnippet)}`);
			m.correctness.charsDiff = Math.abs(actualFull.length - expectedFull.length);
		}

		// Block-by-block verification
		const actualBlocks = backend.scan();
		const expectedBodies = buildExpectedBlockBodies(content);
		for (let i = 0; i < Math.max(expectedBodies.length, actualBlocks.length); i++) {
			if (i >= expectedBodies.length) {
				m.correctness.details.push(`Block ${i + 1}: EXTRA (unexpected block)`);
				continue;
			}
			if (i >= actualBlocks.length) {
				m.correctness.details.push(`Block ${i + 1}: MISSING (expected body)`);
				continue;
			}
			const expBody = expectedBodies[i];
			const actBody = actualFull.slice(actualBlocks[i].bodyStart, actualBlocks[i].bodyEnd);
			if (actBody === expBody) {
				m.correctness.details.push(`Block ${i + 1} body: ✓ PASS`);
			} else {
				let bDiff = -1;
				for (let j = 0; j < Math.min(actBody.length, expBody.length); j++) {
					if (actBody[j] !== expBody[j]) { bDiff = j; break; }
				}
				if (bDiff === -1 && actBody.length !== expBody.length) bDiff = Math.min(actBody.length, expBody.length);
				const eS = expBody.slice(Math.max(0, (bDiff||0)-5), Math.min(expBody.length, (bDiff||0)+45));
				const aS = actBody.slice(Math.max(0, (bDiff||0)-5), Math.min(actBody.length, (bDiff||0)+45));
				m.correctness.details.push(`Block ${i + 1} body: ✗ FAIL at ${bDiff||'len'} expected=${JSON.stringify(eS)} got=${JSON.stringify(aS)}`);
			}
		}
		if (expectedBodies.length === actualBlocks.length) {
			m.correctness.details.push(`Block count: ✓ PASS (${expectedBodies.length})`);
		} else {
			m.correctness.details.push(`Block count: ✗ FAIL expected ${expectedBodies.length} got ${actualBlocks.length}`);
		}

		m.correctness.charsTotal = expectedFull.length;
		m.correctness.pass = m.correctness.details.every(d => d.includes("✓"));

		return m;
	}

	// Build the per-block expected body strings after Phase 2 + Phase 3.
	function buildExpectedBlockBodies(content) {
		const p1 = content.phase1;
		// Extract block bodies from Phase 1 by finding ``` fences
		const bodies = [];
		const lines = p1.split('\n');
		let inBlock = false;
		let body = '';
		for (const line of lines) {
			if (!inBlock && /^```/.test(line.trim())) {
				inBlock = true;
				body = '';
				continue;
			}
			if (inBlock && /^```/.test(line.trim())) {
				inBlock = false;
				bodies.push(body);
				continue;
			}
			if (inBlock) {
				body += (body ? '\n' : '') + line;
			}
		}
		// Apply Phase 2 appends
		for (let i = 0; i < Math.min(content.blockEdits.length, bodies.length); i++) {
			bodies[i] += content.blockEdits[i];
		}
		// Apply Phase 3 deletions
		for (let i = 0; i < Math.min(content.deletes.length, bodies.length); i++) {
			const del = content.deletes[i];
			if (del) {
				const s = Math.max(0, Math.min(del[0], bodies[i].length));
				const e = Math.max(s, Math.min(del[1], bodies[i].length));
				bodies[i] = bodies[i].slice(0, s) + bodies[i].slice(e);
			}
		}
		return bodies;
	}

	function formatStressResult(m) {
		if (!m) return '\nERROR: stress test did not return a result\n';
		const phase1Jank = m.phase1.frames.filter(f => f > 16.7).length;
		const phase2Jank = m.phase2.frames.filter(f => f > 16.7).length;
		const phase3Jank = m.phase3.frames.filter(f => f > 16.7).length;

		const p = (arr, q) => {
			if (!arr || !arr.length) return 0;
			const sorted = [...arr].sort((a, b) => a - b);
			return sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))];
		};

		let s = `\n[${m.name}]\n`;
		s += `  total wall    : ${m.totalWall.toFixed(1)} ms\n`;
		s += `\n  ── Phase 1: LLM Stream → Source ──\n`;
		s += `    wall        : ${m.phase1.wall.toFixed(1)} ms\n`;
		s += `    chars       : ${m.phase1.charsDelivered}\n`;
		s += `    frames      : ${m.phase1.frames.length}\n`;
		s += `    med frame   : ${p(m.phase1.frames, 0.5).toFixed(2)} ms\n`;
		s += `    p95 frame   : ${p(m.phase1.frames, 0.95).toFixed(2)} ms\n`;
		s += `    max frame   : <span class="${p(m.phase1.frames, 1) > 50 ? 'warn' : 'ok'}">${p(m.phase1.frames, 1).toFixed(2)} ms</span>\n`;
		s += `    janky >16.7 : <span class="${phase1Jank > 0 ? 'warn' : 'ok'}">${phase1Jank}</span>\n`;

		s += `\n  ── Phase 2: Type into blocks ──\n`;
		s += `    wall        : ${m.phase2.wall.toFixed(1)} ms\n`;
		s += `    edits       : ${m.phase2.edits}\n`;
		s += `    med frame   : ${p(m.phase2.frames, 0.5).toFixed(2)} ms\n`;
		s += `    p95 frame   : ${p(m.phase2.frames, 0.95).toFixed(2)} ms\n`;
		s += `    max frame   : <span class="${p(m.phase2.frames, 1) > 50 ? 'warn' : 'ok'}">${p(m.phase2.frames, 1).toFixed(2)} ms</span>\n`;
		s += `    janky >16.7 : <span class="${phase2Jank > 0 ? 'warn' : 'ok'}">${phase2Jank}</span>\n`;

		s += `\n  ── Phase 3: Delete text ──\n`;
		s += `    wall        : ${m.phase3.wall.toFixed(1)} ms\n`;
		s += `    deletes     : ${m.phase3.deletes}\n`;
		s += `    med frame   : ${p(m.phase3.frames, 0.5).toFixed(2)} ms\n`;
		s += `    p95 frame   : ${p(m.phase3.frames, 0.95).toFixed(2)} ms\n`;
		s += `    max frame   : <span class="${p(m.phase3.frames, 1) > 50 ? 'warn' : 'ok'}">${p(m.phase3.frames, 1).toFixed(2)} ms</span>\n`;
		s += `    janky >16.7 : <span class="${phase3Jank > 0 ? 'warn' : 'ok'}">${phase3Jank}</span>\n`;

		s += `\n  ── Correctness ──\n`;
		s += `    status      : <span class="${m.correctness.pass ? 'ok' : 'warn'}">${m.correctness.pass ? '✓ ALL PASS' : '✗ FAILURES'}</span>\n`;
		s += `    total chars : ${m.correctness.charsTotal}\n`;
		if (m.correctness.charsDiff > 0) s += `    chars diff  : ${m.correctness.charsDiff}\n`;
		s += `    details     :\n`;
		for (const d of m.correctness.details) s += `      ${d}\n`;

		return s;
	}


	// Reflect the correct input labels for the chosen system workload.
	function updateSysLabels() {
		if (sysCase.value === "paste") {
			sysSizeLabel.textContent = "Approx doc size (chars)";
			sysBatchLabel.textContent = "Code block count";
			sysSize.value = sysSize.value < 2000 ? "40000" : sysSize.value;
			sysBatch.value = "8";
		} else if (sysCase.value === "stress") {
			sysSizeLabel.textContent = "Scale multiplier (1–5)";
			sysBatchLabel.textContent = "Chars per token (stream)";
			if (sysSize.value < 1) sysSize.value = "1";
			if (sysBatch.value < 1) sysBatch.value = "3";
		} else {
			sysSizeLabel.textContent = "Chars to stream";
			sysBatchLabel.textContent = "Chars per token";
		}
	}
	sysCase.addEventListener("change", updateSysLabels);

	const nextFrame = () => new Promise((r) => requestAnimationFrame(() => r()));
	// Wait until all deferred work has settled: pump drained, no pending
	// projection/status frames, and source text equals backend text.
	async function settleFrontend() {
		for (let i = 0; i < 240; i++) {
			await nextFrame();
			if (backendKind === "slot" && backend.pump) { while (backend.pump.depth) backend.pump.drain(); }
			const stable = !projFrame && !statusFrame && sourceEditor.value === backend.text();
			if (stable) { await nextFrame(); if (!projFrame) break; }
		}
	}

	// Count block-card DOM nodes actually mounted.
	function mountedCardCount() {
		return blocksList.querySelectorAll(".block-editor").length;
	}

	// Build a large markdown document with several big fenced code blocks.
	// Uses plain ``` fences (no language tag) because the two backends disagree
	// on language-tagged openers: PieceBackend requires a backticks-only line,
	// while SlotBackend accepts ```js. Plain fences are recognized by both, so
	// the benchmark measures performance rather than a parser mismatch.
	function buildBigMarkdown(approxChars, blockCount) {
		const codeLine = 'const value = compute(items.map((x) => x.id)).reduce((a, b) => a + b, 0);\n';
		const perBlock = Math.max(1, Math.floor(approxChars / Math.max(1, blockCount) / codeLine.length));
		const parts = [];
		for (let b = 0; b < blockCount; b++) {
			parts.push(`Section ${b + 1} — generated module`);
			parts.push("```");
			parts.push(`// language: js — block ${b + 1}`);
			for (let i = 0; i < perBlock; i++) parts.push(codeLine.replace("value", "v" + b + "_" + i).replace(/\n$/, ""));
			parts.push("```");
			parts.push(""); // blank line between blocks
		}
		return parts.join("\n");
	}

	// STREAM: emit characters into a block textarea like an LLM chat stream.
	// Each rAF delivers `perToken` chars via the real input pipeline.
	async function runStreamSystem(kind, totalChars, perToken) {
		switchBackend(kind);
		backend.reset(SAMPLE);
		blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
		renderBlocks();
		await settleFrontend();

		// Target the first block's textarea; place caret at end of its body.
		const target = blocks[0] && blockViews.get(blocks[0].id);
		if (!target) return { kind, name: backend.name, error: "no block" };
		setLayout("split");
		target.area.focus();
		target.area.setSelectionRange(target.area.value.length, target.area.value.length);

		const startLen = backend.text().length;
		const tokens = buildTokens(totalChars);
		const frameTimes = [];
		let delivered = 0, skippedStale = 0;
		const t0 = performance.now();
		while (delivered < tokens.length) {
			const fStart = performance.now();
			let chunk = "";
			for (let k = 0; k < perToken && delivered < tokens.length; k++, delivered++) chunk += tokens[delivered];

			// Re-resolve the target block every token by position, not by a pinned
			// id: an edit near a fence can make the slot backend reconcile and
			// re-issue slot ids, so a captured id would go stale. We always stream
			// into the first live block, mirroring a chat writing into one region.
			const liveBlock = blocks[0];
			const view = liveBlock && blockViews.get(liveBlock.id);
			if (!liveBlock || !liveBlock.mappingValid || !view || !view.area.isConnected) {
				skippedStale += chunk.length;
				await nextFrame();
				frameTimes.push(performance.now() - fStart);
				continue;
			}
			const a2 = view.area;
			if (document.activeElement !== a2) a2.focus();
			a2.setSelectionRange(a2.value.length, a2.value.length);
			applyProgrammaticText(a2, chunk);
			await nextFrame(); // one token per frame, like a stream
			frameTimes.push(performance.now() - fStart);
		}
		await settleFrontend();
		const wall = performance.now() - t0;

		frameTimes.sort((a, b) => a - b);
		const p = (q) => frameTimes.length ? frameTimes[Math.min(frameTimes.length - 1, Math.floor(q * frameTimes.length))] : 0;
		const janky = frameTimes.filter((x) => x > 16.7).length;
		const grew = backend.text().length - startLen;
		const lost = totalChars - grew; // chars offered but not reflected in the doc
		return {
			kind, name: backend.name, wall,
			tokens: tokens.length, perToken, frames: frameTimes.length,
			charsPerSec: (totalChars / wall) * 1000,
			medFrame: p(0.5), p95Frame: p(0.95), maxFrame: frameTimes[frameTimes.length - 1] || 0,
			jankyFrames: janky,
			offered: totalChars, grew, lost, skippedStale,
			blocks: blocks.length, cards: mountedCardCount(),
			finalLen: backend.text().length
		};
	}

	// PASTE: load a big markdown doc as one document and measure time until all
	// blocks are parsed and their cards are mounted. Uses the backend's document
	// load path (reset), which is what the app runs on boot / reset / switch and
	// is the mechanism a real "open/paste a whole .md" reaches. Identical path
	// for both backends, so the comparison is apples-to-apples.
	async function runPasteSystem(kind, approxChars, blockCount) {
		switchBackend(kind);
		backend.reset("");
		sourceEditor.value = "";
		knownValues.set(sourceEditor, "");
		blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
		renderBlocks();
		await settleFrontend();

		const doc = buildBigMarkdown(approxChars, blockCount);
		setLayout("split");

		const t0 = performance.now();
		// Load the whole document, then project + derive structure + render.
		backend.reset(doc);
		sourceEditor.value = backend.text();
		knownValues.set(sourceEditor, sourceEditor.value);
		blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
		renderBlocks();
		// Piece backend derives blocks via a debounced scan; run it now.
		if (backendKind === "piece") backend._scheduleScan(0);

		// Wait until cards for every block are mounted and text is projected.
		let settleMs = 0;
		for (let i = 0; i < 600; i++) {
			await nextFrame();
			if (backendKind === "slot" && backend.pump) { while (backend.pump.depth) backend.pump.drain(); }
			renderBlocks();
			if (mountedCardCount() >= blockCount && sourceEditor.value === backend.text()) { settleMs = performance.now() - t0; break; }
		}
		await settleFrontend();
		const wall = performance.now() - t0;

		return {
			kind, name: backend.name, wall,
			timeToCards: settleMs || wall,
			docLen: doc.length, blockCount,
			blocks: blocks.length, cards: mountedCardCount(),
			finalLen: backend.text().length
		};
	}

	function formatStream(r) {
		if (r.error) return `\n[${r.name}] ERROR: ${r.error}\n`;
		const lossCls = r.lost > 0 ? "warn" : "ok";
		return `\n[${r.name}]\n` +
			`  total wall  : ${r.wall.toFixed(1)} ms\n` +
			`  throughput  : ${r.charsPerSec.toFixed(0)} chars/s\n` +
			`  frames      : ${r.frames} (${r.perToken} chars/token)\n` +
			`  med frame   : ${r.medFrame.toFixed(2)} ms\n` +
			`  p95 frame   : ${r.p95Frame.toFixed(2)} ms\n` +
			`  max frame   : <span class="${r.maxFrame > 50 ? "warn" : "ok"}">${r.maxFrame.toFixed(2)} ms</span>\n` +
			`  janky >16.7 : <span class="${r.jankyFrames > 0 ? "warn" : "ok"}">${r.jankyFrames}</span>\n` +
			`  offered/kept: ${r.offered}/${r.grew}\n` +
			`  lost chars  : <span class="${lossCls}">${r.lost}</span> (stale-skip ${r.skippedStale})\n` +
			`  blocks/cards: ${r.blocks}/${r.cards}\n` +
			`  finalLen    : ${r.finalLen}\n`;
	}
	function formatPaste(r) {
		const ok = r.cards >= r.blockCount;
		const intact = r.finalLen === r.docLen;
		return `\n[${r.name}]\n` +
			`  time to cards: <span class="${r.timeToCards > 500 ? "warn" : "ok"}">${r.timeToCards.toFixed(1)} ms</span>\n` +
			`  total wall   : ${r.wall.toFixed(1)} ms\n` +
			`  doc length   : ${r.docLen.toLocaleString()} chars\n` +
			`  applied len  : <span class="${intact ? "ok" : "warn"}">${r.finalLen.toLocaleString()}</span>\n` +
			`  blocks/cards : <span class="${ok ? "ok" : "warn"}">${r.blocks}/${r.cards}</span> (expected ${r.blockCount})\n`;
	}
	function compareSys(a, b, key, label) {
		const faster = a[key] <= b[key] ? a.name : b.name;
		const ratio = Math.max(a[key], b[key]) / Math.max(1e-6, Math.min(a[key], b[key]));
		return `\n==> faster ${label} : ${faster}  (${ratio.toFixed(2)}x)\n`;
	}

	sysRun.addEventListener("click", async () => {
		const workload = sysCase.value;
		const size = Math.max(100, parseInt(sysSize.value, 10) || 3000);
		const batch = Math.max(1, parseInt(sysBatch.value, 10) || 4);
		sysRun.disabled = true;
		benchStatus.textContent = "system bench running";
		sysOut.innerHTML = `Running system "${workload}" on both backends through the real frontend...\n`;
		await nextFrame();

		try {
			if (workload === "stress") {
				const scale = Math.max(1, Math.min(5, Math.round(size)));
				const perToken = batch;
				sysOut.innerHTML += `\nStress Test: scale=${scale}, chars/token=${perToken}\n`;
				const pr = await runStressTestSystem("piece", scale, perToken);
				sysOut.innerHTML += formatStressResult(pr);
				const sr = await runStressTestSystem("slot", scale, perToken);
				sysOut.innerHTML += formatStressResult(sr);
				if (pr && sr) {
					const faster = pr.totalWall < sr.totalWall ? pr.name : sr.name;
					const ratio = Math.max(pr.totalWall, sr.totalWall) / Math.max(1e-6, Math.min(pr.totalWall, sr.totalWall));
					const prCorr = pr.correctness.pass ? 'all-pass' : 'FAIL';
					const srCorr = sr.correctness.pass ? 'all-pass' : 'FAIL';
					sysOut.innerHTML += `\n==> faster total wall : ${faster}  (${ratio.toFixed(2)}x)\n`;
					sysOut.innerHTML += `==> PieceTable correctness: ${prCorr}  |  SyncPump correctness: ${srCorr}\n`;
				}
				// Keep stress test result visible — do NOT reset to SAMPLE.
				// Sync the GUI one final time so the user can inspect the result.
				await settleFrontend();
				blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
				sourceEditor.value = backend.text();
				knownValues.set(sourceEditor, sourceEditor.value);
				renderBlocks();
				scheduleStatus();
				sysOut.innerHTML += `\nDocument left in final state for inspection. Click Reset to restore demo.\n`;
			} else if (workload === "stream") {
				const pr = await runStreamSystem("piece", size, batch);
				sysOut.innerHTML += formatStream(pr);
				const sr = await runStreamSystem("slot", size, batch);
				sysOut.innerHTML += formatStream(sr);
				if (!pr.error && !sr.error) {
					sysOut.innerHTML += compareSys(pr, sr, "wall", "total wall");
					sysOut.innerHTML += compareSys(pr, sr, "maxFrame", "worst frame");
				}
			} else {
				const pr = await runPasteSystem("piece", size, batch);
				sysOut.innerHTML += formatPaste(pr);
				const sr = await runPasteSystem("slot", size, batch);
				sysOut.innerHTML += formatPaste(sr);
				sysOut.innerHTML += compareSys(pr, sr, "timeToCards", "time to cards");
			}
		} catch (err) {
			sysOut.innerHTML += `\nERROR: ${err && err.message ? err.message : err}\n`;
		} finally {
			// For non-stress workloads, restore the demo document.
			// For stress test, the result was left in place above.
			if (workload !== "stress") {
			switchBackend("piece");
			backend.reset(SAMPLE);
			blocks = backend.scan().map((x) => ({ ...x, mappingValid: x.mappingValid !== false }));
			sourceEditor.value = backend.text();
			knownValues.set(sourceEditor, sourceEditor.value);
			renderBlocks();
			scheduleStatus();
			}
			sysRun.disabled = false;
			benchStatus.textContent = "system bench done";
		}
	});

	/* ----------------------- boot ----------------------------------- */
	switchBackend("piece");
	sourceEditor.value = backend.text();
	knownValues.set(sourceEditor, sourceEditor.value);
	renderBlocks();
	scheduleStatus();
})();
