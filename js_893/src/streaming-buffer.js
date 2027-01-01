/* Streaming buffer helper (shared logic idea).
 * Buffers tokens and flushes ~2x/sec when visible/expanded,
 * or once on completion when collapsed or inactive.
 */
(() => {
  'use strict';

  class StreamingBuffer {
    constructor({ onFlush, isExpanded, isActive }) {
      this.onFlush = onFlush;
      this.isExpanded = isExpanded;
      this.isActive = isActive;
      this.buffer = '';
      this.lastFlush = 0;
      this.flushIntervalMs = 500; // ~2 times per second
      this.timer = null;
      this.totalReceived = 0;
      this.startTime = null;
    }

    start() {
      this.startTime = performance.now();
      this.buffer = '';
      this.totalReceived = 0;
      this.lastFlush = performance.now();
    }

    add(token) {
      if (!token) return;
      this.buffer += token;
      this.totalReceived += token.length;
      if (!this.startTime) this.startTime = performance.now();

      const now = performance.now();
      const expanded = this.isExpanded ? this.isExpanded() : true;
      const active = this.isActive ? this.isActive() : document.hasFocus();

      // Flush live only if expanded + active
      if (expanded && active && now - this.lastFlush >= this.flushIntervalMs) {
        this.flush();
      } else {
        // schedule a pending flush if not already
        this._scheduleLateFlush();
      }
    }

    _scheduleLateFlush() {
      if (this.timer) return;
      this.timer = setTimeout(() => {
        this.timer = null;
        const expanded = this.isExpanded ? this.isExpanded() : true;
        const active = this.isActive ? this.isActive() : document.hasFocus();
        if (expanded && active) {
          this.flush();
        }
      }, this.flushIntervalMs);
    }

    flush(force = false) {
      if (this.timer) {
        clearTimeout(this.timer);
        this.timer = null;
      }
      if (!this.buffer) return;

      const text = this.buffer;
      this.buffer = '';
      this.lastFlush = performance.now();
      try {
        this.onFlush(text);
      } catch (e) { console.warn('stream flush error', e); }
    }

    finish(finalText) {
      if (this.timer) {
        clearTimeout(this.timer);
        this.timer = null;
      }
      if (this.buffer) {
        this.onFlush(this.buffer);
        this.buffer = '';
      }
      if (finalText && finalText.length > this.totalReceived) {
        // catch any missed final chunk
        const missing = finalText.slice(this.totalReceived);
        if (missing) this.onFlush(missing);
      }
    }

    getSpeed() {
      if (!this.startTime || this.totalReceived === 0) return { chars: 0, rate: 0 };
      const secs = Math.max(0.001, (performance.now() - this.startTime) / 1000);
      return {
        chars: this.totalReceived,
        rate: this.totalReceived / secs
      };
    }
  }

  window.StreamingBuffer = StreamingBuffer;
})();
