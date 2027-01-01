// Real-browser scroll-preservation test for the System Benchmark contract.
// Spins up a local HTTP server, drives Chromium via Playwright, and asserts
// that setRangeText(inserted, start, end, "end") — the exact code path used
// by applyProgrammaticText during the stream workload — does NOT move scrollTop
// on a textarea the user has already scrolled.
import http from "node:http";
import { chromium } from "playwright";
import path from "node:path";
import fs from "node:fs";

const PORT = 9877;
const DIR = path.resolve("B:\\eds\\js");

const server = http.createServer((req, res) => {
  const url = new URL(req.url, `http://localhost:${PORT}`);
  const filePath = path.join(DIR, url.pathname === "/" ? "index.html" : url.pathname);
  fs.readFile(filePath, (err, data) => {
    if (err) { res.writeHead(404); res.end("not found"); return; }
    const ext = path.extname(filePath);
    const types = { ".html": "text/html", ".js": "application/javascript", ".css": "text/css", ".ico": "image/x-icon" };
    res.writeHead(200, { "Content-Type": types[ext] || "application/octet-stream" });
    res.end(data);
  });
});

await new Promise(r => server.listen(PORT, r));
console.log(`Serving ${DIR} on http://localhost:${PORT}`);

const browser = await chromium.launch({ headless: true });
const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });

await page.goto(`http://localhost:${PORT}/`, { waitUntil: "networkidle" });
await page.waitForSelector(".block-textarea");

// Open benchmark panel.
await page.click("button:has-text('Benchmark')");
await page.waitForTimeout(200);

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
  { timeout: 15000 }
);

// Set a known scrollTop on the first block textarea, then run the EXACT
// setRangeText sequence that applyProgrammaticText uses for the stream.
const result = await page.evaluate(() => {
  const ta = document.querySelector(".block-textarea");
  // Ensure textarea is scrollable and set a known scrollTop.
  ta.scrollTop = 300;
  ta.focus();
  ta.setSelectionRange(ta.value.length, ta.value.length);

  // Snapshot before.
  const before = { scrollTop: ta.scrollTop, scrollHeight: ta.scrollHeight, clientHeight: ta.clientHeight };

  // This is the exact sequence applyProgrammaticText runs for the stream:
  //   area.setRangeText(text, area.selectionStart, area.selectionEnd, "end");
  // followed by processBlockInput which derives delta and calls applyEditAt.
  // We replicate the DOM part (setRangeText) since that's where the browser
  // may adjust scrollTop.
  ta.setRangeText(" [streamed]", ta.selectionStart, ta.selectionEnd, "end");

  // Snapshot after one rAF (let any browser scroll-settle happen).
  return new Promise(resolve => {
    requestAnimationFrame(() => {
      resolve({
        before,
        after: {
          scrollTop: ta.scrollTop,
          scrollHeight: ta.scrollHeight,
          clientHeight: ta.clientHeight,
          valueLen: ta.value.length,
        },
        preserved: ta.scrollTop === before.scrollTop,
      });
    });
  });
});

console.log("\n--- setRangeText(..., 'end') scroll test ---");
console.log(`Before: scrollTop=${result.before.scrollTop}, scrollHeight=${result.before.scrollHeight}, clientHeight=${result.before.clientHeight}`);
console.log(`After:  scrollTop=${result.after.scrollTop}, valueLen=${result.after.valueLen}`);
console.log(`Scroll preserved: ${result.preserved}`);

if (!result.preserved) {
  console.error("\nFAIL: setRangeText(..., 'end') moved scrollTop during stream-like insert");
  await browser.close();
  server.close();
  process.exit(1);
}

// ---- Now test the full applyProgrammaticText call via the exposed hook ----
const fullResult = await page.evaluate(() => {
  const ta = document.querySelector(".block-textarea");
  ta.scrollTop = 300;
  ta.focus();
  ta.setSelectionRange(ta.value.length, ta.value.length);
  const before = { scrollTop: ta.scrollTop };

  // Call the production function (exposed as window._applyProgrammaticText).
  if (typeof window._applyProgrammaticText !== "function") {
    return { error: "window._applyProgrammaticText is not exposed — cannot test production path" };
  }
  window._applyProgrammaticText(ta, " [full-stream]");
  return new Promise(resolve => {
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        resolve({
          before,
          after: { scrollTop: ta.scrollTop, valueLen: ta.value.length },
          preserved: ta.scrollTop === before.scrollTop,
        });
      });
    });
  });
});

console.log("\n--- applyProgrammaticText production scroll test ---");
if (fullResult.error) {
  console.log(`SKIP: ${fullResult.error}`);
  console.log("(Falling back to setRangeText-only test above — add window._applyProgrammaticText exposure in app.js to enable this.)");
} else {
  console.log(`Before: scrollTop=${fullResult.before.scrollTop}`);
  console.log(`After:  scrollTop=${fullResult.after.scrollTop}, valueLen=${fullResult.after.valueLen}`);
  console.log(`Scroll preserved: ${fullResult.preserved}`);

  if (!fullResult.preserved) {
    console.error("\nFAIL: applyProgrammaticText moved scrollTop during stream-like insert");
    await browser.close();
    server.close();
    process.exit(1);
  }
}

console.log("\nPASS: scroll position preserved during System Benchmark-style stream");
await browser.close();
server.close();
