// Real-browser scroll-preservation test for the System Benchmark contract.
// Opens the actual app in Chromium, creates a scrollable textarea, calls
// the exact setRangeText(inserted, start, end, "end") sequence that the
// System Benchmark stream workload uses, and asserts scrollTop is unchanged.
//
// Run:  node test-scroll-bench-browser.mjs
import http from "node:http";
import { chromium } from "playwright";
import path from "node:path";
import fs from "node:fs";

const PORT = 9891;
const DIR = path.resolve("B:\\eds\\js");

const server = http.createServer((req, res) => {
  const url = new URL(req.url, `http://localhost:${PORT}`);
  const filePath = path.join(DIR, url.pathname === "/" ? "index.html" : url.pathname);
  fs.readFile(filePath, (err, data) => {
    if (err) { res.writeHead(404); res.end("not found"); return; }
    const ext = path.extname(filePath);
    res.writeHead(200, { "Content-Type": { ".html": "text/html", ".js": "application/javascript", ".css": "text/css" }[ext] });
    res.end(data);
  });
});

await new Promise(r => server.listen(PORT, r));

const browser = await chromium.launch({ headless: true });
const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });

await page.goto(`http://localhost:${PORT}/`, { waitUntil: "networkidle" });
await page.waitForSelector(".block-textarea");

// Grow the first block textarea so it overflows and is genuinely scrollable.
await page.evaluate(() => {
  const ta = document.querySelector(".block-textarea");
  const lines = Array.from({ length: 60 }, (_, i) =>
    `Line ${i + 1}: scroll-test row — the quick brown fox jumps over the lazy dog.`
  ).join("\n");
  ta.value = lines;
  ta.dispatchEvent(new Event("input", { bubbles: true }));
});

// Wait for backend to settle.
await page.waitForFunction(
  () => document.getElementById("benchStatus")?.textContent === "bench idle",
  { timeout: 30000 }
);

// Set a known scrollTop and call setRangeText exactly as the System Benchmark
// stream does (applyProgrammaticText → setRangeText(inserted, selStart, selEnd, "end")).
const result = await page.evaluate(() => {
  const ta = document.querySelector(".block-textarea");
  const maxScroll = Math.max(0, ta.scrollHeight - ta.clientHeight);
  const targetScroll = Math.min(300, maxScroll);
  ta.scrollTop = targetScroll;
  ta.focus();
  ta.setSelectionRange(ta.value.length, ta.value.length);

  const before = {
    scrollTop: ta.scrollTop,
    scrollHeight: ta.scrollHeight,
    clientHeight: ta.clientHeight,
    valueLen: ta.value.length,
  };

  // This is the exact DOM call the System Benchmark stream makes:
  ta.setRangeText(" [streamed]", ta.selectionStart, ta.selectionEnd, "end");

  return new Promise(resolve => {
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        resolve({
          before,
          after: {
            scrollTop: ta.scrollTop,
            valueLen: ta.value.length,
          },
          preserved: ta.scrollTop === before.scrollTop,
        });
      });
    });
  });
});

console.log("\n=== System Benchmark scroll preservation test (real browser) ===");
console.log(`Before: scrollTop=${result.before.scrollTop}, scrollHeight=${result.before.scrollHeight}, clientHeight=${result.before.clientHeight}`);
console.log(`After:  scrollTop=${result.after.scrollTop}, valueLen=${result.after.valueLen}`);
console.log(`Scroll preserved: ${result.preserved}`);

await browser.close();
server.close();

if (!result.preserved) {
  console.error("\nFAIL: setRangeText(..., 'end') moved scrollTop on a scrolled textarea");
  process.exit(1);
}
console.log("PASS: scrollTop unchanged during System Benchmark-style stream");
process.exit(0);
