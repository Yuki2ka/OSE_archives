/* Pumped text-store backend. Syntax deliberately does not live here. */
class GapBuffer {
  constructor(text = '') { this.value = text; }
  replace(start, end, inserted) {
    const s = Math.max(0, Math.min(start, this.value.length));
    const e = Math.max(s, Math.min(end, this.value.length));
    this.value = this.value.slice(0, s) + inserted + this.value.slice(e);
    return { start:s, end:e, inserted };
  }
  toString() { return this.value; }
}
class SyncPump {
  constructor(apply) { this.apply = apply; this.queue = []; this.scheduled = false; this.stats = { offered:0, applied:0, coalesced:0 }; }
  offer(edit) { this.queue.push(edit); this.stats.offered++; if (!this.scheduled) { this.scheduled=true; requestAnimationFrame(() => this.flush()); } return true; }
  flush() {
    this.scheduled=false;
    // Adjacent inserts at the same logical caret are deliberately retained in
    // order; source offsets may have changed between arbitrary edits.
    while (this.queue.length) { this.apply(this.queue.shift()); this.stats.applied++; }
  }
  get depth() { return this.queue.length; }
}
class SlotBackend {
  constructor() { this.name='SyncPump (pumped)'; this.buffer=new GapBuffer(); this.pump=new SyncPump((e)=>this.buffer.replace(e.start,e.end,e.inserted)); this.stats={applied:0,ops:0}; }
  reset(text) { this.buffer=new GapBuffer(text); this.pump=new SyncPump((e)=>this.buffer.replace(e.start,e.end,e.inserted)); this.stats={applied:0,ops:0}; }
  flush() { if(this.pump.depth) this.pump.flush(); this.stats.applied=this.pump.stats.applied; }
  text() { this.flush(); return this.buffer.toString(); }
  applyEdit(edit) { this.pump.offer(edit); this.stats.ops++; return edit; }
}
window.SlotBackend=SlotBackend;
