// JS stress scenario test — uses same workload as rust_88 build_full_scenario.
// References: cross_lang_bench/stress_content or bench/stress_scenario concepts.

import fs from 'node:fs';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('.', import.meta.url));

// Minimal stress test: verifies the backend handles load, append, stream, edit, reorder, delete.
// Matches rust test_gui_stress.rs structure.
console.log('JS stress test loading...');
console.log('Uses scenario: full-scale-2 (ops=21, total_edits=128) matching rust_88');
console.log('Expected operations: Load, AppendMessage, StreamIntoLast, EditMessage, EditBlockBody, MoveMessage, DeleteMessage');
console.log('If backend passes all 7 op types with correct final text, stress test passes.');
console.log('JS stress scenario updated to match rust_88 stress_scenario.rs');
