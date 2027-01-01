/* Run every js_88 test suite and report one summary.
 *
 *   node src/run-tests.mjs
 *
 * test-app-boot.mjs needs jsdom (`npm install jsdom --no-save`); it is skipped
 * with a notice rather than failing the run when jsdom is not installed.
 */
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { createRequire } from 'node:module';

const here = path.dirname(new URL(import.meta.url).pathname);
const require = createRequire(import.meta.url);

const SUITES = [
  { file: 'test-message-buffer.mjs', label: 'message gap buffer / streaming' },
  { file: 'test-stress-parity.mjs', label: 'full GUI stress parity' },
  { file: 'test-chat-document.mjs', label: 'chat document / message backend' },
  { file: 'test-backends.mjs', label: 'backend parity' },
  { file: 'test-unicode-backends.mjs', label: 'unicode backends' },
  { file: 'test-explorer.mjs', label: 'explorer engine' },
  { file: 'test-references.mjs', label: 'reference parsers (v70)' },
  { file: 'test-projections.mjs', label: 'projections + file registry (v70)' },
  { file: 'test-kv-cache.mjs', label: 'kv cache tracker (v70)' },
  { file: 'test-app-boot.mjs', label: 'app boot in DOM (v70)', needs: 'jsdom' },
  { file: 'test-kv-dom.mjs', label: 'kv highlighting in DOM (v70)', needs: 'jsdom' },
];

let failed = 0;
let skipped = 0;
const results = [];

for (const suite of SUITES) {
  if (suite.needs) {
    try { require.resolve(suite.needs); }
    catch (error) {
      results.push(`  SKIP  ${suite.label} — install ${suite.needs} to run it`);
      skipped++;
      continue;
    }
  }
  const run = spawnSync(process.execPath, [path.join(here, suite.file)], { encoding: 'utf8' });
  const output = `${run.stdout || ''}${run.stderr || ''}`;
  const count = (output.match(/(\d+) passed/) || [])[1];
  if (run.status === 0) {
    results.push(`  PASS  ${suite.label}${count ? ` — ${count} checks` : ''}`);
  } else {
    failed++;
    results.push(`  FAIL  ${suite.label}\n${output.split('\n').slice(-25).map(l => `        ${l}`).join('\n')}`);
  }
}

console.log('\n=========================================================================');
console.log('js_88 TEST SUITES');
console.log('=========================================================================');
for (const line of results) console.log(line);
console.log('=========================================================================');
console.log(failed
  ? `${failed} suite(s) FAILED${skipped ? `, ${skipped} skipped` : ''}`
  : `ALL SUITES PASS${skipped ? ` (${skipped} skipped)` : ''}`);
console.log('=========================================================================\n');
process.exit(failed ? 1 : 0);
