/* Unified GUI: only text storage changes; ChatMLSyntax is shared by both backends. 
 * Improved: toggle panels (TEXT/MESSAGES/BLOCKS/FILES) with color state.
 * Added features: Switch role, Move up/down, Delete message card, Card expand/collapse,
 * integrated image, audio, video link parser and view, and panel long-press selection.
 */
(() => {
'use strict';
const {START,END,parse}=window.ChatMLSyntax;
const imStart=(role)=>START+role;
const SAMPLE=`${imStart('system')}
You are a concise assistant.

Welcome
![logo](images/avatar.png)

Listen to our introduction
audio/intro.mp3

Watch our demo video
video/demo.mp4

Policy
\`\`\`text
Answer directly and safely.
\`\`\`
${END}
${imStart('user')}
Explain how this editor works.

Example
\`\`\`js
console.log("One source; two editable projections.");
\`\`\`
${END}
`;
const source=document.querySelector('#source'),messagesEl=document.querySelector('#messages'),blocksEl=document.querySelector('#blocks');
const kvUnderlay=document.querySelector('#kvUnderlay'),kvStatus=document.querySelector('#kvStatus');
const panesEl=document.querySelector('#panes');
const status=document.querySelector('#status'),sourceInfo=document.querySelector('#sourceInfo'),messageInfo=document.querySelector('#messageInfo'),blockInfo=document.querySelector('#blockInfo');
const backendButtons=[...document.querySelectorAll('[data-backend]')];
const panelButtons=[...document.querySelectorAll('#panelToggles [data-panel]')];
const views={message:new Map(),block:new Map(),media:new Map()};
const emptyTree=()=>({messages:[],blocks:[],images:[],audios:[],files:[],diagnostics:[]});
let backendKind='message',backend=null,tree=emptyTree(),before=new WeakMap(),known=new WeakMap(),revision=0,frame=0,renderForce=false;

// Panel visibility state: all visible initially
const visiblePanels=new Set(['source','messages','blocks','explorer']);

// Expanded/collapsed states. A panel-wide checkbox supplies the default;
// per-card overrides keep an individual card usable while its siblings remain
// collapsed, matching the Python frontend's behavior.
const collapseAllState = { message: false, block: false };
const collapsedOverrides = new Map();
const collapseAllInputs = {
  message: document.querySelector('#collapseMessages'),
  block: document.querySelector('#collapseBlocks'),
};

function collapseKey(kind, id) { return `${kind}:${String(id)}`; }
function isCardCollapsed(kind, id) {
  const override = collapsedOverrides.get(collapseKey(kind, id));
  return override === undefined ? !!collapseAllState[kind] : override;
}
function setCardCollapsed(kind, id, collapsed) {
  const key = collapseKey(kind, id);
  if (collapsed === !!collapseAllState[kind]) collapsedOverrides.delete(key);
  else collapsedOverrides.set(key, collapsed);
}
function applyCardCollapse(card, toggle, collapsed) {
  card.classList.toggle('collapsed', collapsed);
  if (toggle) toggle.textContent = collapsed ? '▸' : '▼';
}
function setPanelCollapsed(kind, collapsed) {
  collapseAllState[kind] = collapsed;
  const prefix = `${kind}:`;
  for (const key of [...collapsedOverrides.keys()]) {
    if (key.startsWith(prefix)) collapsedOverrides.delete(key);
  }
  const input = collapseAllInputs[kind];
  if (input) input.checked = collapsed;
  scheduleRender(true);
}

for (const [kind, input] of Object.entries(collapseAllInputs)) {
  input?.addEventListener('change', () => setPanelCollapsed(kind, input.checked));
}

// Inject custom collapse styling
const customStyle = document.createElement('style');
customStyle.textContent = `
  .card.collapsed textarea {
    display: none !important;
  }
`;
document.head.appendChild(customStyle);

function autosizeTextarea(el){
  if(!el||!el.offsetParent)return;
  el.style.height='auto';
  el.style.height=el.scrollHeight+'px';
}

function updatePanesLayout(){
  // Ensure at least one visible
  if(visiblePanels.size===0){
    visiblePanels.add('source');
    const btn=document.querySelector('[data-panel="source"]');
    if(btn) btn.classList.add('active');
  }
  // Toggle hidden class on pane elements
  for(const pane of panesEl.querySelectorAll('.pane')){
    const panel=pane.dataset.panel;
    if(visiblePanels.has(panel)){
      pane.classList.remove('hidden');
    } else {
      pane.classList.add('hidden');
    }
  }
  // Update grid columns based on count and wider source
  const count=visiblePanels.size;
  if(count===1){
    panesEl.style.gridTemplateColumns='1fr';
  } else {
    const cols=[];
    for(const panel of visiblePanels){
      if(panel==='source'){
        cols.push('1.15fr');
      } else {
        cols.push('1fr');
      }
    }
    panesEl.style.gridTemplateColumns=cols.join(' ');
  }
  // Update button active states
  for(const btn of panelButtons){
    const panel=btn.dataset.panel;
    btn.classList.toggle('active', visiblePanels.has(panel));
  }
}

function togglePanel(panel){
  if(visiblePanels.has(panel)){
    if(visiblePanels.size===1) return; // keep at least one
    visiblePanels.delete(panel);
  } else {
    visiblePanels.add(panel);
  }
  updatePanesLayout();
  scheduleRender(true);
}

function makeBackend(kind){
  if(kind==='message') return new MessageBackend();
  return kind==='slot'?new SlotBackend():new PieceTextBackend();
}
function switchBackend(kind){
  if(backend&&kind===backendKind) return;
  const text=backend?backend.text():SAMPLE;
  backendKind=kind;
  backend=makeBackend(kind);
  backend.reset(text);
  const backendText=backend.text();
  backendButtons.forEach(b=>b.classList.toggle('active',b.dataset.backend===kind));
  const nameEl=document.querySelector('#backendName');
  if(nameEl) nameEl.textContent=backend.name;
  tree=emptyTree();
  source.value=backendText;
  known.set(source,backendText);
  
  if (window.ExplorerUI) {
    const engine = window.ExplorerUI.getEngine();
    if (engine) {
      engine.backend = backend;
    }
  }
  // The projection manager keeps its originals and file bindings across a
  // backend swap; only the document authority it edits through changes.
  ensureProjections();

  scheduleRender(true);
}
/* Same UTF-16 surrogate-pair guard as the PieceTable: `diff` compares
 * individual UTF-16 code units, so its raw common-prefix/suffix indices can
 * land between the two halves of an astral character (surrogate pair) even
 * when the two full strings are ASCII-only in most other places. Snap the
 * boundary back one unit whenever that happens so the emitted edit range
 * always contains whole codepoints. */
function isHighSurrogateCode(code) { return code >= 0xd800 && code <= 0xdbff; }
function isLowSurrogateCode(code) { return code >= 0xdc00 && code <= 0xdfff; }
function diff(a,b){
  let s=0,n=Math.min(a.length,b.length);
  while(s<n&&a.charCodeAt(s)===b.charCodeAt(s))s++;
  if (s > 0 && s < a.length && isHighSurrogateCode(a.charCodeAt(s - 1)) && isLowSurrogateCode(a.charCodeAt(s))) s--;
  if (s > 0 && s < b.length && isHighSurrogateCode(b.charCodeAt(s - 1)) && isLowSurrogateCode(b.charCodeAt(s))) s--;
  let ae=a.length,be=b.length;
  while(ae>s&&be>s&&a.charCodeAt(ae-1)===b.charCodeAt(be-1)){ae--;be--;}
  if (ae > s && ae < a.length && isHighSurrogateCode(a.charCodeAt(ae - 1)) && isLowSurrogateCode(a.charCodeAt(ae))) { ae++; be++; }
  return{start:s,end:ae,inserted:b.slice(s,be)};
}
function capture(el){before.set(el,el.value);}
function node(kind,id){return(kind==='message'?tree.messages:tree.blocks).find(n=>n.id===id);}
function syncTree(){
  if(backend&&typeof backend.tree==='function'){tree=backend.tree();return tree;}
  tree=parse(backend.text(),tree);return tree;
}
function originPanel(kind){return kind==='message'?'messages':kind==='block'?'blocks':kind;}
function needsProjectionSync(kind){
  const panel=originPanel(kind);
  if(visiblePanels.has('source')&&panel!=='source')return true;
  if(visiblePanels.has('messages')&&panel!=='messages')return true;
  if(visiblePanels.has('blocks')&&panel!=='blocks')return true;
  if(visiblePanels.has('explorer'))return true;
  return false;
}
function afterEdit(origin,kind){revision++;known.set(origin,origin.value);if(needsProjectionSync(kind))scheduleRender(false);else updateLightStatus();}
/* One status renderer for both the light and full render paths: diagnostics
 * win, then a transient note (projection/link result), then the steady line. */
function statusLine(){
  if(tree.diagnostics&&tree.diagnostics.length){
    return `<span class="bad">${tree.diagnostics.join(' · ')}</span>`;
  }
  const mode=backendKind==='message'?'message store':backendKind==='slot'?'queued sync':'direct sync';
  const base=`revision ${revision} · ${mode} · panels: ${[...visiblePanels].join(',')}`;
  if(!statusNote)return base;
  return `${base} · <span class="${statusNoteBad?'bad':'note'}">${statusNote}</span>`;
}
function updateLightStatus(){
  if(visiblePanels.has('source')){
    const text=backend?backend.text():'';
    sourceInfo.textContent=`${text.length.toLocaleString()} chars`;
    renderKvHighlight();
  }
  status.innerHTML=statusLine();
}
function apply(start,end,inserted,origin){backend.applyEdit({start,end,inserted});afterEdit(origin,'source');}
function applyCardEdit(kind,id,delta,origin){
  try{
    if(kind==='message'&&typeof backend.editMessageContent==='function'){backend.editMessageContent(id,delta.start,delta.end,delta.inserted);afterEdit(origin,'message');return;}
    if(kind==='block'&&typeof backend.editBlockBody==='function'){backend.editBlockBody(id,delta.start,delta.end,delta.inserted);afterEdit(origin,'block');return;}
  }catch(err){console.warn('message-local edit fallback',err);}
  syncTree();
  const live=node(kind,id);if(!live)return;
  backend.applyEdit({start:live.bodyStart+delta.start,end:live.bodyStart+delta.end,inserted:delta.inserted});
  afterEdit(origin,kind);
}

function cycleMessageRole(messageId) {
  window.appSyncTree();
  const msgs = tree.messages || [];
  const msg = msgs.find(m => m.id === messageId);
  if (!msg) return;
  const current = msg.role || "";
  const roles = ['system', 'user', 'assistant'];
  let idx = roles.indexOf(current);
  const newRole = roles[(idx + 1) % roles.length];
  
  if (typeof backend.setMessageRole === 'function') {
    backend.setMessageRole(messageId, newRole);
  } else {
    const text = backend.text();
    const openStart = parseInt(msg.openStart, 10);
    const openEnd = parseInt(msg.openEnd, 10);
    const line = text.slice(openStart, openEnd);
    const after = START.length;
    let roleStart, roleEnd;
    if (current && current !== "unnamed") {
      const found = line.indexOf(current, after);
      if (found < 0) return;
      roleStart = openStart + found;
      roleEnd = roleStart + current.length;
    } else {
      roleStart = roleEnd = openStart + after;
    }
    const newId = `m:${newRole}:${msg.ordinal}`;
    if (window.ExplorerUI) {
      const engine = window.ExplorerUI.getEngine();
      if (engine) engine.store.rename_message(messageId, newId).then(() => window.ExplorerUI.refreshModes());
    }
    backend.applyEdit({ start: roleStart, end: roleEnd, inserted: newRole });
  }
  revision++;
  scheduleRender(true);
}

function moveMessage(messageId, direction) {
  window.appSyncTree();
  const msgs = tree.messages || [];
  const index = msgs.findIndex(m => m.id === messageId);
  if (index === -1) return;
  const other = index + direction;
  if (other < 0 || other >= msgs.length) return;
  
  if (typeof backend.moveMessage === 'function') {
    if (!backend.moveMessage(messageId, direction)) return;
  } else {
    const first = direction < 0 ? msgs[other] : msgs[index];
    const second = direction < 0 ? msgs[index] : msgs[other];
    function getMessageSpan(msg) {
      const start = parseInt(msg.openStart, 10);
      const end = msg.closed ? parseInt(msg.closeEnd, 10) : parseInt(msg.bodyEnd, 10);
      return { start, end };
    }
    const text = backend.text();
    const a = getMessageSpan(first);
    const b = getMessageSpan(second);
    if (a.end > b.start) { console.error("cannot reorder: malformed message spans"); return; }
    const between = text.slice(a.end, b.start);
    const swapped = text.slice(b.start, b.end) + between + text.slice(a.start, a.end);
    backend.applyEdit({ start: a.start, end: b.end, inserted: swapped });
  }
  revision++;
  scheduleRender(true);
}

async function deleteMessage(messageId) {
  const msgs = tree.messages || [];
  const msg = msgs.find(m => m.id === messageId);
  if (!msg) return;

  const performDelete = async () => {
    if (window.ExplorerUI) {
      const engine = window.ExplorerUI.getEngine();
      if (engine) {
        const records = await engine.attachmentsForMessage(messageId);
        for (const record of records) {
          if (record.mode !== "none") {
            await engine.setMode(engine.absPath(record.path), tree, messageId, "none");
            tree = parse(backend.text(), tree);
          }
          await engine.store.delete(record.path, messageId);
        }
      }
    }

    if (typeof backend.deleteMessage === 'function') {
      backend.deleteMessage(messageId);
    } else {
      const text = backend.text();
      const start = parseInt(msg.openStart, 10);
      let end = msg.closed ? parseInt(msg.closeEnd, 10) : parseInt(msg.bodyEnd, 10);
      while (end < text.length && text[end] === "\n") end++;
      backend.applyEdit({ start: start, end: end, inserted: "" });
    }
  };

  await performDelete();
  revision++;

  if (window.ExplorerUI && window.ExplorerUI.activeMessageId === messageId) {
    window.ExplorerUI.activeMessageId = null;
  }

  scheduleRender(true);
  if (window.ExplorerUI) {
    setTimeout(() => window.ExplorerUI.refreshModes(), 100);
  }
}

function makeCard(kind,n){
  const card=document.createElement('section'),head=document.createElement('header'),tag=document.createElement('span'),label=document.createElement('span'),meta=document.createElement('span'),area=document.createElement('textarea');
  card.className='card';card.dataset.id=n.id;card.dataset.kind=kind;head.className='card-head';tag.className='tag';meta.className='meta';
  
  // Collapse toggle caret
  const collapseToggle = document.createElement('span');
  collapseToggle.className = 'card-collapse-toggle';
  collapseToggle.style.cursor = 'pointer';
  collapseToggle.style.marginRight = '6px';
  collapseToggle.style.fontWeight = 'bold';
  collapseToggle.style.color = 'var(--muted)';
  applyCardCollapse(card, collapseToggle, isCardCollapsed(kind, n.id));
  collapseToggle.addEventListener('click', (e) => {
    e.stopPropagation();
    const collapsed = !isCardCollapsed(kind, n.id);
    setCardCollapsed(kind, n.id, collapsed);
    applyCardCollapse(card, collapseToggle, collapsed);
  });

  tag.textContent=kind==='message'?'MESSAGE':'CODE';
  
  label.textContent=kind==='message'?n.role:blockCardLabel(n);
  if (kind === 'message') {
    label.style.cursor = 'pointer';
    label.style.textDecoration = 'underline dotted';
    label.title = 'Click to switch role';
    label.addEventListener('click', (e) => {
      e.stopPropagation();
      cycleMessageRole(n.id);
    });
  }

  head.append(collapseToggle,tag,label,meta);

  if (kind === 'message') {
    const actions = document.createElement('span');
    actions.className = 'card-actions';
    actions.style.marginLeft = 'auto';
    actions.style.marginRight = '8px';
    actions.style.display = 'flex';
    actions.style.gap = '4px';

    const btnUp = document.createElement('button');
    btnUp.type = 'button';
    btnUp.textContent = '▲';
    btnUp.title = 'Move Up';
    btnUp.style.padding = '1px 5px';
    btnUp.style.fontSize = '8px';
    btnUp.style.border = '1px solid var(--line)';
    btnUp.style.background = 'var(--bg)';
    btnUp.style.cursor = 'pointer';
    btnUp.addEventListener('click', (e) => {
      e.stopPropagation();
      moveMessage(n.id, -1);
    });

    const btnDown = document.createElement('button');
    btnDown.type = 'button';
    btnDown.textContent = '▼';
    btnDown.title = 'Move Down';
    btnDown.style.padding = '1px 5px';
    btnDown.style.fontSize = '8px';
    btnDown.style.border = '1px solid var(--line)';
    btnDown.style.background = 'var(--bg)';
    btnDown.style.cursor = 'pointer';
    btnDown.addEventListener('click', (e) => {
      e.stopPropagation();
      moveMessage(n.id, 1);
    });

    const btnDelete = document.createElement('button');
    btnDelete.type = 'button';
    btnDelete.textContent = '✕';
    btnDelete.title = 'Delete Message';
    btnDelete.style.padding = '1px 5px';
    btnDelete.style.fontSize = '8px';
    btnDelete.style.border = '1px solid var(--line)';
    btnDelete.style.background = '#fbebe8';
    btnDelete.style.color = '#a13b28';
    btnDelete.style.fontWeight = 'bold';
    btnDelete.style.cursor = 'pointer';
    btnDelete.addEventListener('click', (e) => {
      e.stopPropagation();
      deleteMessage(n.id);
    });

    const btnSave = document.createElement('button');
    btnSave.type = 'button';
    btnSave.textContent = 'SAVE';
    btnSave.title = 'Save message to file';
    btnSave.style.padding = '1px 5px';
    btnSave.style.fontSize = '8px';
    btnSave.style.border = '1px solid var(--line)';
    btnSave.style.background = '#ece9de';
    btnSave.style.fontWeight = 'bold';
    btnSave.style.cursor = 'pointer';
    btnSave.addEventListener('click', (e) => {
      e.stopPropagation();
      const bodyStart = n.bodyStart || 0;
      const bodyEnd = n.bodyEnd || 0;
      const originalBody = backend.text().substring(bodyStart, bodyEnd);
      const blob = new Blob([originalBody], { type: 'text/markdown' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = 'message.md';
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 100);
      setStatusNote('Downloaded message.md');
    });

    actions.append(btnUp, btnDown, btnSave, btnDelete);
    head.append(actions);

    card.btnUp = btnUp;
    card.btnDown = btnDown;
  }

  let projectionPicker=null;
  if (kind === 'block') {
    // Per-block projection picker plus explicit disk actions.  Everything the
    // picker does routes through ProjectionManager, so the block body in the
    // document is the only mutated state and the full form always stays
    // recoverable from the originals store.
    const actions = document.createElement('span');
    actions.className = 'card-actions block-actions';

    projectionPicker = document.createElement('select');
    projectionPicker.className = 'projection-picker';
    projectionPicker.title = 'Block representation';
    for (const value of window.Projections.PROJECTION_TYPES) {
      const option = document.createElement('option');
      option.value = value; option.textContent = value;
      projectionPicker.append(option);
    }
    projectionPicker.value = projectionKindFor(n.id);
    projectionPicker.addEventListener('change', () => applyProjection(n.id, projectionPicker.value));
    projectionPicker.addEventListener('click', e => e.stopPropagation());

    const btnLink = miniButton('LINK', 'Link this block to a file on disk', () => linkBlockToFile(n.id));
    const btnSync = miniButton('SYNC', 'Write this block to its linked file', () => syncBlockToFile(n.id));

    // Include checkbox for file-chunk blocks: linked (checked) = the file's
    // content is in the message; unchecking detaches/removes it (unlink).
    const includeBox = document.createElement('input');
    includeBox.type = 'checkbox';
    includeBox.title = 'include in message (link/unlink)';
    includeBox.style.margin = '0 2px 0 6px';
    includeBox.addEventListener('click', (e) => e.stopPropagation());
    includeBox.addEventListener('change', () => {
      const isFile = n.name && !n.unnamed && !String(n.name).trim().startsWith('```');
      if (!isFile || !n.messageId) {
        includeBox.checked = !includeBox.checked;
        return;
      }
      window.ExplorerUI?.toggleBlockInclude(n.name, n.messageId, includeBox.checked);
    });
    actions.append(projectionPicker, includeBox, btnLink, btnSync);
    head.append(actions);
    card.projectionPicker = projectionPicker;
    card.includeBox = includeBox;
  }

  area.spellcheck=false;area.wrap='off';area.dataset.kind=kind;area.dataset.id=n.id;
  area.addEventListener('beforeinput',()=>capture(area));
  area.addEventListener('input',()=>{
    const d=diff(before.get(area)??known.get(area)??'',area.value);
    applyCardEdit(kind,area.dataset.id,d,area);
  });
  
  if (kind === 'message') {
    area.addEventListener('focusin', () => {
      if (window.ExplorerUI) window.ExplorerUI.setActiveMessage(n.id);
    });
    card.addEventListener('click', () => {
      if (window.ExplorerUI) window.ExplorerUI.setActiveMessage(n.id);
    });
  }

  card.append(head,area);

  if (kind === 'message' && n.id === 'draft') {
    card.style.border = '1px dashed var(--line)';
    label.textContent = `${currentDraftRole} (draft)`;
    label.style.fontStyle = 'italic';
    const actionsEl = card.querySelector('.card-actions');
    if (actionsEl) actionsEl.style.display = 'none';
    meta.style.display = 'none';
  }

  return{card,label,meta,area,projectionPicker,collapseToggle};
}

function miniButton(text,title,onClick){
  const button=document.createElement('button');
  button.type='button';button.textContent=text;button.title=title;
  button.className='mini-button';
  button.addEventListener('click',e=>{e.stopPropagation();onClick();});
  return button;
}

/* ── KV cache highlighting ───────────────────────────────────────────────
 * Paints the ChatML source panel to show how much of the prompt a server
 * could reuse from its KV cache: green up to the first divergence from the
 * text as it stood at the last inference, pink from there on.
 *
 * The highlight is a <pre> underlay behind the transparent textarea, because a
 * textarea cannot colour sub-ranges.  Only two spans are ever created, so a
 * repaint is one replaceChildren call. */
const kvTracker=window.KvCacheTracker?new window.KvCacheTracker():null;

/* Snapshot the current text as fully cached.
 *
 * Called from exactly two places — a finished LLM reply and the IMAGINE KV
 * CACHED button — so the button exercises the production path rather than a
 * parallel mock. */
function kvMarkInferred(reason){
  if(!kvTracker)return;
  const chars=kvTracker.markInferred(backend.text());
  renderKvHighlight();
  setStatusNote(`${reason}: ${chars.toLocaleString()} chars marked cached`);
}
function kvClear(){
  if(!kvTracker)return;
  kvTracker.clear();
  renderKvHighlight();
}
function renderKvHighlight(){
  if(!kvUnderlay||!kvTracker)return;
  // Painting a hidden panel is wasted work; scheduleRender repaints on reopen.
  if(!visiblePanels.has('source')){
    if(kvStatus)kvStatus.replaceChildren();
    return;
  }
  const text=backend?backend.text():'';
  const view=kvTracker.boundary(text,backend?backend.revision:null);
  if(!view){
    kvUnderlay.replaceChildren();
    if(kvStatus)kvStatus.replaceChildren();
    return;
  }
  const green=document.createElement('span');
  green.className='kv-green';
  green.textContent=text.slice(0,view.greenEnd);
  const pink=document.createElement('span');
  pink.className='kv-pink';
  pink.textContent=text.slice(view.greenEnd);
  // A trailing newline is not rendered by <pre>, so the last line would lose
  // its tint and the underlay could also come up one line short.
  const tail=document.createTextNode('\n');
  kvUnderlay.replaceChildren(green,pink,tail);
  syncKvScroll();
  renderKvStatus(view);
}
function renderKvStatus(view){
  if(!kvStatus)return;
  const percent=Math.round(view.reusable*100);
  const swatch=document.createElement('span');
  swatch.className=`kv-swatch ${view.dirty?'pink':'green'}`;
  const label=document.createElement('span');
  label.textContent=`kv: ${view.greenEnd.toLocaleString()} / ${view.currentLength.toLocaleString()} chars (${percent}% reusable)`;
  label.title=view.dirty
    ?'An edit landed inside the cached prompt; everything after it must be recomputed.'
    :'The cached prompt is still an exact prefix; only new text needs computing.';
  kvStatus.replaceChildren(swatch,label);
}
/* The underlay does not scroll itself: it mirrors the textarea. */
function syncKvScroll(){
  if(!kvUnderlay)return;
  kvUnderlay.scrollTop=source.scrollTop;
  kvUnderlay.scrollLeft=source.scrollLeft;
}
source.addEventListener('scroll',syncKvScroll,{passive:true});

/* ── LLM chat ────────────────────────────────────────────────────────────
 * Sends the current ChatML messages to an OpenAI-compatible provider and
 * streams the reply straight into a new assistant message.  Streaming goes
 * through the normal backend edit path, so every backend (MessageStore,
 * PieceTable, SyncPump) sees exactly the workload real typing produces. */
let llm=null,llmBusy=false,llmAbort=null;

// Streaming speed stats (always collected, shown even if collapsed)
let llmSpeedStats = { chars: 0, start: 0, lastRate: 0 };

function updateLlmSpeedDisplay(chars, rate) {
  // Always update status even if message card is collapsed
  const rateStr = rate > 0 ? `${rate.toFixed(0)} ch/s` : '';
  setStatusNote(`LLM streaming… ${chars} chars ${rateStr}`.trim());
}
function ensureLlm(){
  if(!llm&&window.LlmProvider) llm=new window.LlmProvider.LlmProviderManager();
  return llm;
}
function currentChatMessages(){
  syncTree();
  const text=backend.text();
  const out=[];
  for(const msg of tree.messages||[]){
    const body=text.slice(msg.bodyStart,msg.bodyEnd);
    // An empty trailing assistant turn is the placeholder we are about to
    // fill, not context to send.
    if(msg.role==='assistant'&&!body.trim())continue;
    out.push(new window.LlmProvider.LlmMessage(msg.role||'user',body));
  }
  return out;
}
function modelsMenuText(manager){
  const serverLabel=manager.serverEnabled?'[3] disable server':'[3] enable server';
  const listLabel=manager.modelScanning
    ? `[*]  list models (${manager.modelCount} found {scanning... wait for scan end})`
    : `[*]  list models (${manager.modelCount} found)`;
  return 'model command:\n'+
    `  ${listLabel}\n`+
    '  [2] add model by path\n'+
    `  ${serverLabel}\n`+
    'Reply with the option number (1-3) or any key for option 1.';
}
function renderVirtualProviders(){
  if(window.ExplorerUI?.renderVirtualProviders) window.ExplorerUI.renderVirtualProviders();
}
/* MODELS button: the expected models discover menu.
 *   [*]  list models (N found)   <- any key / Enter runs this
 *   [2] add model by path
 *   [3] enable server            <- toggles to "disable server"
 * While the background scan runs the label reads "{scanning... wait for scan
 * end}" and option 1 BLOCKS until it settles (or a timeout), then shows the
 * noise-free selectable list; picking an entry activates + persists it. */
async function llmDiscoverModels(){
  const manager=ensureLlm();
  if(!manager)return;
  setStatusNote('LLM: discovering models…');
  manager.startBackgroundScan({includeOnline:true});
  while(true){
    const screen=modelsMenuText(manager);
    const key=String(prompt(screen,'')??'').trim();
    let option=1;
    if(key==='2')option=2;
    else if(key==='3')option=3;
    // (any other key, including '' and '1') -> option 1
    if(option===1){
      setStatusNote('LLM: waiting for model scan…');
      await manager.waitModelScan(15000); // block until fetch returns / timeout
      if(!manager.providers.length) await manager.discover({includeOnline:true});
      renderVirtualProviders();
      const list=manager.formatSelectableList();
      const adapter=window.ExplorerUI?.getAdapter?.();
      const choice=String(prompt(`${list}\n\nSelect provider (number; Enter=1; Esc=cancel):`,'1')??'').trim();
      const index=(choice===''||choice==='1')?0:(parseInt(choice,10)||0)-1;
      const provider=await manager.activateByIndex(index,{adapter});
      if(!provider){ setStatusNote('LLM: selection cancelled',true); return; }
      renderVirtualProviders();
      setStatusNote(`LLM provider: ${provider.displayLabel}`);
      return;
    }
    if(option===2){
      const path=prompt('model path (.provider.json):');
      if(path===null)return;
      try{
        const adapter=window.ExplorerUI?.getAdapter?.();
        const result=await manager.addModelByPath(path,{adapter});
        renderVirtualProviders();
        setStatusNote(result);
        alert(result);
      }catch(error){
        alert(`add model by path failed: ${error.message||error}`);
      }
      return;
    }
    if(option===3){
      const result=manager.serverEnabled?manager.disableServer():await manager.enableServer();
      renderVirtualProviders();
      setStatusNote(result);
      alert(result);
      return;
    }
  }
}
async function llmSendCurrentChat(){
  const manager=ensureLlm();
  if(!manager)return;
  if(llmBusy){ llmAbort?.abort(); setStatusNote('LLM cancelled',true); return; }
  const messages=currentChatMessages();
  if(!messages.length){setStatusNote('LLM: no messages',true);return;}
  let provider=manager.active;
  if(!provider){
    const discovered=await manager.discover({includeOnline:null});
    provider=discovered[0]||null;
  }
  if(!provider){
    setStatusNote('LLM: no provider. Use MODELS to pick one.',true);
    return;
  }

  llmBusy=true;
  llmAbort=new AbortController();
  updateLlmButton();
  setStatusNote(`LLM running: ${provider.displayLabel}`);

  // Open an empty assistant turn, then append each delta at its end.  The
  // message id is re-resolved every chunk because a backend may reallocate
  // ids during a structural reparse mid-stream.
  const assistantId=appendChatMessage('assistant','');

  // Streaming buffer: ~2x/sec updates if expanded + window active;
  // otherwise full flush on finish. Speed collected always.
  llmSpeedStats = { chars: 0, start: performance.now(), lastRate: 0 };

  const streamBuffer = new window.StreamingBuffer({
    onFlush: (chunk) => {
      appendToMessage(assistantId, chunk);
      llmSpeedStats.chars += chunk.length;
      const secs = Math.max(0.001, (performance.now() - llmSpeedStats.start) / 1000);
      llmSpeedStats.lastRate = llmSpeedStats.chars / secs;
      updateLlmSpeedDisplay(llmSpeedStats.chars, llmSpeedStats.lastRate);
      // Light render; heavy render only on final or if forced
      scheduleRender(false);
    },
    isExpanded: () => {
      const live = (tree.messages || []).find(m => m.id === assistantId) || (tree.messages || [])[(tree.messages || []).length-1];
      if (!live) return true;
      return !isCardCollapsed('message', live.id);
    },
    isActive: () => document.hasFocus()
  });
  streamBuffer.start();

  const onToken=(token)=>{
    streamBuffer.add(token);
  };

  try{
    const content=await manager.completeChat(messages,{provider,onToken,signal:llmAbort.signal});
    if(!llmSpeedStats.chars && content) streamBuffer.add(content);
    streamBuffer.finish(content || '');
    // The server now holds KV state for the whole prompt plus this reply.
    kvMarkInferred('LLM done');
    const finalChars = llmSpeedStats.chars || (content ? content.length : 0);
    setStatusNote(`LLM done: ${finalChars} chars @ ${(llmSpeedStats.lastRate||0).toFixed(0)} ch/s`);
  }catch(error){
    streamBuffer.finish('');
    if(error.name==='AbortError') setStatusNote('LLM cancelled',true);
    else setStatusNote(`LLM error: ${error.message||error}`,true);
  }finally{
    llmBusy=false;llmAbort=null;
    updateLlmButton();
    scheduleRender(true);
  }
}
/* Append a whole message; returns the id the backend gave it. */
function appendChatMessage(role,content){
  if(typeof backend.document?.appendMessage==='function'){
    const message=backend.document.appendMessage(role,content);
    revision++;
    scheduleRender(true);
    return message.id;
  }
  const text=backend.text();
  const prefix=(!text||text.endsWith('\n'))?'':'\n';
  const body=content&&!content.endsWith('\n')?content+'\n':content;
  backend.applyEdit({start:text.length,end:text.length,inserted:`${prefix}${imStart(role)}\n${body}${END}\n`});
  revision++;
  syncTree();
  const messages=tree.messages||[];
  return messages.length?messages[messages.length-1].id:'';
}

function importNoteFile() {
  const input = document.createElement('input');
  input.type = 'file';
  input.accept = '.md,.txt';
  input.onchange = (e) => {
    const file = e.target.files[0];
    if (!file) return;
    const reader = new FileReader();
    reader.onload = (evt) => {
      const content = evt.target.result;
      const name = file.name.toLowerCase();
      let stem = name;
      for (const ext of ['.markdown', '.md', '.txt']) {
        if (stem.endsWith(ext)) {
          stem = stem.slice(0, -ext.length);
          break;
        }
      }
      let role = 'user';
      if (stem.endsWith('.sys') || stem.endsWith('.system')) {
        role = 'system';
      } else if (stem.endsWith('.assistant')) {
        role = 'assistant';
      } else if (stem.endsWith('.tool')) {
        role = 'tool';
      } else if (stem.endsWith('.user')) {
        role = 'user';
      }
      appendChatMessage(role, content);
      setStatusNote(`Added ${file.name} as ${role} message`);
    };
    reader.readAsText(file);
  };
  input.click();
}

function msgSpawnNew() {
  appendChatMessage('user', '');
}

async function jsLocalApiAction() {
  const manager = ensureLlm();
  if (!manager) return;
  setStatusNote('Local API: scanning…');
  try {
    const list = await manager.discover({ includeOnline: false });
    for (const p of list) {
      p.virtual = true;
    }
    mergeAndSortProviders(list);
    renderVirtualProviders();
    const count = manager.providers.filter(p => !p.online).length;
    setStatusNote(`Local API: ${count} provider(s) available`);
  } catch (error) {
    setStatusNote(`Local scan failed: ${error.message || error}`, true);
  }
}

async function jsOnlineApiAction() {
  const manager = ensureLlm();
  if (!manager) return;
  setStatusNote('Online API: fetching…');
  try {
    const list = await manager.discover({ includeOnline: true });
    const online = list.filter(p => p.online);
    for (const p of online) {
      p.virtual = true;
    }
    mergeAndSortProviders(online);
    renderVirtualProviders();
    const count = manager.providers.filter(p => p.online).length;
    setStatusNote(`Online API: ${count} provider(s) fetched`);
  } catch (error) {
    setStatusNote(`Online fetch failed: ${error.message || error}`, true);
  }
}

function jsConfigApiAction() {
  const manager = ensureLlm();
  if (!manager) return;
  setStatusNote('Config: re-reading _models…');
  try {
    const saved = manager.savedProviders();
    mergeAndSortProviders(saved);
    renderVirtualProviders();
    setStatusNote('Config: re-read saved configs from _models');
  } catch (error) {
    setStatusNote(`Config load failed: ${error.message || error}`, true);
  }
}

function jsClearVirtualAction() {
  const manager = ensureLlm();
  if (!manager) return;
  manager.providers = manager.providers.filter(p => !p.virtual);
  sortProviders(manager);
  renderVirtualProviders();
  setStatusNote('Cleared virtual providers, kept saved configs');
}

function mergeAndSortProviders(newList) {
  const manager = ensureLlm();
  if (!manager) return;
  for (const p of newList) {
    const idx = manager.providers.findIndex(existing => existing.id === p.id);
    if (idx !== -1) {
      manager.providers[idx] = p;
    } else {
      manager.providers.push(p);
    }
  }
  sortProviders(manager);
}

function sortProviders(manager) {
  const activeId = manager.active ? manager.active.id : null;
  manager.providers.sort((a, b) => {
    const aActive = a.id === activeId;
    const bActive = b.id === activeId;
    if (aActive !== bActive) {
      return bActive - aActive; // active first
    }
    if (a.online !== b.online) {
      return a.online - b.online; // local (online == false) first
    }
    return a.id.localeCompare(b.id);
  });
}

/* Append text at the end of one message body, preferring the message-scoped
 * fast path so a stream does not reparse the whole document per token. */
function appendToMessage(messageId,text){
  if(!text)return;
  if(typeof backend.editMessageContent==='function'&&backend.document){
    try{
      const message=backend.document.message(messageId);
      const at=message.contentLength==null?message.content.length:message.contentLength;
      backend.editMessageContent(messageId,at,at,text);
      revision++;
      return;
    }catch(error){ /* id went stale: fall through to the offset path */ }
  }
  syncTree();
  const live=(tree.messages||[]).find(m=>m.id===messageId)||(tree.messages||[])[tree.messages.length-1];
  if(!live)return;
  backend.applyEdit({start:live.bodyEnd,end:live.bodyEnd,inserted:text});
  revision++;
}
function updateLlmButton(){
  const button=document.querySelector('#llmSend');
  if(!button)return;
  button.textContent=llmBusy?'⏹ STOP':'SEND LLM';
  button.classList.toggle('running',llmBusy);
}

/* ── projections, file bindings ──────────────────────────────────────────
 * A single ProjectionManager instance follows the active backend.  It owns the
 * originals store (recoverable full text of every folded block) and the file
 * registry (block <-> disk bindings), both of which outlive a backend swap. */
let projections=null;
function ensureProjections(){
  if(!window.ProjectionManager)return null;
  if(!projections){
    projections=new window.ProjectionManager(backend,{adapter:explorerAdapter()});
  } else {
    projections.setBackend(backend);
    projections.setAdapter(explorerAdapter());
  }
  return projections;
}
function explorerAdapter(){
  const engine=window.ExplorerUI&&window.ExplorerUI.getEngine();
  return engine?engine.adapter:null;
}
function projectionKindFor(blockId){
  const manager=ensureProjections();
  if(!manager)return 'full';
  try{
    const state=manager.state(blockId);
    return state?state.projectionType:'full';
  }catch(error){return 'full';}
}
async function applyProjection(blockId,kind){
  const manager=ensureProjections();
  if(!manager)return;
  try{
    await manager.apply(blockId,kind);
    revision++;
    scheduleRender(true);
    setStatusNote(`${blockId} → ${kind}`);
  }catch(error){
    // A merge conflict is expected user feedback, not a crash: the document is
    // left untouched and the picker snaps back to the live state.
    setStatusNote(`projection failed: ${error.message||error}`,true);
    scheduleRender(true);
  }
}
async function linkBlockToFile(blockId){
  const manager=ensureProjections();
  if(!manager)return;
  if(!explorerAdapter()){setStatusNote('choose a folder in the explorer first',true);return;}
  syncTree();
  const block=(tree.blocks||[]).find(b=>b.id===blockId);
  const suggested=block&&!block.unnamed?block.name:'';
  const path=prompt('Link this block to file (relative to the chosen folder):',suggested);
  if(!path)return;
  try{
    const binding=await manager.linkToFile(blockId,path);
    setStatusNote(`linked → ${binding.filePath}`);
    scheduleRender(true);
  }catch(error){
    setStatusNote(`link failed: ${error.message||error}`,true);
  }
}
async function syncBlockToFile(blockId){
  const manager=ensureProjections();
  if(!manager)return;
  try{
    const binding=await manager.syncToDisk(blockId);
    setStatusNote(`saved → ${binding.filePath}`);
  }catch(error){
    setStatusNote(`sync failed: ${error.message||error}`,true);
  }
}
/* Adopt external edits to linked files after asking, never silently. */
async function checkLinkedFileChanges(){
  const manager=ensureProjections();
  if(!manager)return;
  let changes=[];
  try{ changes=await manager.pollFileChanges(); }catch(error){ return; }
  for(const change of changes){
    if(change.kind==='deleted'){
      setStatusNote(`linked file missing: ${change.path}`,true);
      continue;
    }
    if(!confirm(`${change.path} changed on disk.\n\nReplace the block content with the file?`))continue;
    try{
      await manager.acceptExternalChange(change);
      revision++;
      scheduleRender(true);
    }catch(error){
      setStatusNote(`cannot import ${change.path}: ${error.message||error}`,true);
    }
  }
}
/* Expand a bare `src/app.py` mention into a real fenced file chunk, reusing
 * the explorer engine so the result is identical to attaching from the tree
 * (same chunk shape, same attachment record, same "full" mode). */
async function attachFileReference(node){
  const engine=window.ExplorerUI&&window.ExplorerUI.getEngine();
  if(!engine){setStatusNote('choose a folder in the explorer first',true);return;}
  if(!node.messageId){setStatusNote('reference is not inside a message',true);return;}
  try{
    syncTree();
    await engine.setMode(engine.absPath(node.source),tree,node.messageId,'full');
    revision++;
    scheduleRender(true);
    window.ExplorerUI.refreshModes();
    setStatusNote(`attached ${node.source}`);
  }catch(error){
    setStatusNote(`attach failed: ${error.message||error}`,true);
  }
}

let statusNote='',statusNoteBad=false,statusNoteTimer=0;
function setStatusNote(text,bad=false){
  statusNote=text;statusNoteBad=bad;
  clearTimeout(statusNoteTimer);
  statusNoteTimer=setTimeout(()=>{statusNote='';updateLightStatus();},6000);
  updateLightStatus();
}

function blockFenceLabel(n){
  const title=(n.title||'').trim();
  return title&&title!=='plain text'?`\`\`\`${title}`:'```';
}
function blockCardLabel(n){
  const name=(n.name&&!n.unnamed)?n.name:(n.name||'Unnamed block');
  return `${name}  ${blockFenceLabel(n)}`;
}
/* v70: reference cards come from the shared parser tree (tree.images /
 * tree.audios / tree.files) instead of being re-scanned per message here.
 * The parser already assigns stable IDs across edits, so a card, its preview,
 * and any audio player survive typing elsewhere in the document.  Offsets in
 * the tree are absolute, so no per-message rebasing is needed. */
function mediaNodesFromTree(){
  const out=[];
  const push=(ref,mediaKind,cardKind)=>{
    out.push({
      id:ref.id,
      media:true,
      kind:'media',
      cardKind,
      mediaKind,
      source:ref.source,
      messageId:ref.messageId,
      bodyStart:ref.start,
      bodyEnd:ref.end,
      closed:true
    });
  };
  for(const ref of tree.images||[]) push(ref,'image','image');
  for(const ref of tree.audios||[]) push(ref,videoKindFor(ref.source)||'audio','audio');
  for(const ref of tree.files||[]) push(ref,'file','file');
  // Video references still come from MediaParser: they are not a distinct
  // reference array in the shared tree, and re-scanning only the message
  // bodies keeps their offsets absolute like the arrays above.
  if(window.MediaParser){
    const text=backend.text();
    const claimed=new Set(out.map(n=>`${n.bodyStart}:${n.bodyEnd}`));
    for(const msg of tree.messages||[]){
      const body=text.slice(msg.bodyStart,msg.bodyEnd);
      for(const ref of window.MediaParser.findMediaReferences(body)||[]){
        if(ref.kind!=='video')continue;
        const start=msg.bodyStart+ref.start,end=msg.bodyStart+ref.end;
        if(claimed.has(`${start}:${end}`))continue;
        out.push({id:`${msg.id}:video:${start}`,media:true,kind:'media',cardKind:'video',
          mediaKind:'video',source:ref.source,messageId:msg.id,bodyStart:start,bodyEnd:end,closed:true});
      }
    }
  }
  out.sort((a,b)=>a.bodyStart-b.bodyStart);
  return out;
}
function videoKindFor(source){
  return window.MediaParser&&window.MediaParser.getMediaKind(source)==='video'?'video':null;
}
function makeMediaCard(n){
  const card=document.createElement('section'),head=document.createElement('header'),tag=document.createElement('span'),label=document.createElement('span'),meta=document.createElement('span'),area=document.createElement('textarea'),preview=document.createElement('div');
  card.className='card media-card';card.dataset.id=n.id;card.dataset.kind='media';
  head.className='card-head';tag.className='tag';meta.className='meta';
  tag.textContent=(n.mediaKind||'media').toUpperCase();
  label.textContent=n.source;
  meta.textContent=`${n.bodyStart}:${n.bodyEnd}`;
  head.append(tag,label,meta);
  if(n.cardKind==='file'){
    // A plain file mention has nothing to preview.  Offer the one action that
    // makes sense: pull it into the message as a fenced block, which is
    // exactly what the explorer's "full" attach mode does.
    const actions=document.createElement('span');
    actions.className='card-actions';
    actions.append(miniButton('ATTACH','Insert this file as a fenced block',()=>attachFileReference(n)));
    head.append(actions);
  }
  area.spellcheck=false;area.wrap='off';area.dataset.kind='media';area.dataset.id=n.id;
  area.value=n.source;
  known.set(area,n.source);
  area.addEventListener('beforeinput',()=>capture(area));
  area.addEventListener('input',()=>{
    const live=mediaNodesFromTree().find(x=>x.id===area.dataset.id);
    if(!live)return;
    const d=diff(before.get(area)??known.get(area)??'',area.value);
    backend.applyEdit({start:live.bodyStart+d.start,end:live.bodyStart+d.end,inserted:d.inserted});
    afterEdit(area,'blocks');
  });
  preview.className='card-media-container';
  preview.style.display='none';
  card.append(head,area,preview);
  return {card,label,meta,area,preview,renderKey:''};
}
function renderMediaList(nodes,root){
  const map=views.media,ids=new Set(nodes.map(n=>n.id));
  for(const [id,v] of map){
    if(!ids.has(id)){
      window.MediaRenderer?.clearMediaUrls(id);
      v.card.remove();map.delete(id);
    }
  }
  if(nodes.length) root.querySelector('.empty')?.remove();
  for(const n of nodes){
    let v=map.get(n.id);
    if(!v){v=makeMediaCard(n);map.set(n.id,v);}
    v.label.textContent=n.source;
    v.meta.textContent=`${n.bodyStart}:${n.bodyEnd}`;
    if(document.activeElement!==v.area&&v.area.value!==n.source)v.area.value=n.source;
    known.set(v.area,v.area.value);
    const key=`${n.mediaKind}:${n.source}`;
    if(v.renderKey!==key){
      v.renderKey=key;
      // Generic file references have no player/preview; only real media does.
      if(n.cardKind==='file'){
        v.preview.replaceChildren();
        v.preview.style.display='none';
      }else{
        window.MediaRenderer?.renderMediaReferences(n.id,v.preview,[{kind:n.mediaKind,source:n.source}]);
      }
    }
    if(v.card.parentNode!==root)root.appendChild(v.card);
    autosizeTextarea(v.area);
  }
}
function renderBlocksPanel(){
   const scrollEl=blocksEl;
   const snap={top:scrollEl.scrollTop,left:scrollEl.scrollLeft};
   const visibleBlocks=typeof backend?.scan==='function'?backend.scan():(tree.blocks||[]);
   renderList('block',visibleBlocks,blocksEl);
   const mediaNodes=mediaNodesFromTree();
   renderMediaList(mediaNodes,blocksEl);
   // Editor-only settings block (a model/config file opened from the explorer)
   // rendered in the blocks list with an include checkbox in its caption.
   // It is STABLE: always shown while the editor is open (never removed by
   // attach state); the parsed duplicate is skipped inside renderList, so the
   // settings card is the single editor — no card swap, no respawn.
   const settingsEditor=window.ExplorerUI?.settingsEditor;
   const settingsOpen=settingsEditor?.el ? true : false;
   window.ExplorerUI?.attachSettingsBlock?.();
   if(!visibleBlocks.length&&!mediaNodes.length&&!settingsOpen){
     const e=document.createElement('div');e.className='empty';
     e.textContent='No Markdown code fences or media references inside messages.';
     blocksEl.replaceChildren(e);
   }
   scrollEl.scrollTop=snap.top;
   scrollEl.scrollLeft=snap.left;
 }
let currentDraftRole = 'user';

function renderList(kind,nodes,root){
   const scrollEl=root;
   const snap={top:scrollEl.scrollTop,left:scrollEl.scrollLeft};
   const docText=backend.text();
   
   if (kind === 'message') {
     let shouldRenderDraft = false;
     const msgs = nodes || [];
     if (!msgs.length) {
       shouldRenderDraft = true;
     } else {
       const lastRole = msgs[msgs.length - 1].role;
       if (lastRole === 'assistant' || lastRole === 'system') {
         shouldRenderDraft = true;
       }
     }
     if (shouldRenderDraft) {
       nodes = [...msgs, { id: 'draft', role: currentDraftRole, closed: false, bodyStart: docText.length, bodyEnd: docText.length }];
     }
   }

   // Skip the parsed duplicate of the open settings file: the stable settings
   // card is its editor (no second card, no respawn).
   if(kind==='block'&&window.ExplorerUI?.isSettingsBlock){
     nodes=(nodes||[]).filter(n=>!window.ExplorerUI.isSettingsBlock(n.name));
   }
   const map=views[kind],ids=new Set(nodes.map(n=>n.id));
   for(const[id,v]of map) if(!ids.has(id)){
     v.card.remove();
     map.delete(id);
   }
   root.querySelector('.empty')?.remove();
   let cursor=root.firstChild;
   let idx = 0;
   
   for(const n of nodes){
     let v=map.get(n.id);
     if(!v){v=makeCard(kind,n);map.set(n.id,v);}
     applyCardCollapse(v.card, v.collapseToggle, isCardCollapsed(kind, n.id));
     
     // Enable/disable move buttons based on position in nodes
     if (kind === 'message') {
       if (v.card.btnUp) v.card.btnUp.disabled = (idx === 0);
       if (v.card.btnDown) v.card.btnDown.disabled = (idx === nodes.length - 1);
     }
     idx++;
 
     v.label.textContent=kind==='message'?(n.id==='draft'?`${currentDraftRole} (draft)`:n.role):blockCardLabel(n);
     v.meta.textContent=n.closed===false?'UNFINISHED':`${n.bodyStart}:${n.bodyEnd}`;
     // Include checkbox reflects live attachment state for file chunks.
     if(kind==='block'&&v.includeBox){
       const isFile=n.name&&!n.unnamed&&!String(n.name).trim().startsWith('```');
       v.includeBox.style.display=isFile?'':'none';
       if(isFile&&n.messageId&&window.ExplorerUI){
         window.ExplorerUI.getEngine().modeFor(n.name,n.messageId).then(mode=>{
           if(document.activeElement!==v.includeBox) v.includeBox.checked=!!(mode&&mode!=='none');
         });
       }
     }
     // The picker reflects live projection state, which can change without a
     // user interaction (ID recovery after a structural edit, external file
     // import).  Never fight a select the user currently has open.
     if(v.projectionPicker&&document.activeElement!==v.projectionPicker){
       const live=projectionKindFor(n.id);
       if(v.projectionPicker.value!==live) v.projectionPicker.value=live;
     }
     const body=n.id==='draft'?'':docText.slice(n.bodyStart,n.bodyEnd);
     if(document.activeElement!==v.area&&v.area.value!==body) v.area.value=body;
     known.set(v.area,v.area.value);
 
     if (kind === 'message' && n.id === 'draft') {
       if (!v.area.oninput) {
         v.area.oninput = () => {
           const content = v.area.value;
           if (!content.trim()) return;
           v.area.oninput = null; // Unbind so it only runs once!
           
           // 1. Connect to system by appending message silently on the backend
           const role = currentDraftRole;
           const text=backend.text();
           const prefix=(!text||text.endsWith('\n'))?'':'\n';
           const body=content&&!content.endsWith('\n')?content+'\n':content;
           backend.applyEdit({start:text.length,end:text.length,inserted:`${prefix}${imStart(role)}\n${body}${END}\n`});
           revision++;
           
           // 2. Parse tree to get new ID
           syncTree();
           const messages = tree.messages || [];
           if (messages.length) {
             const realId = messages[messages.length - 1].id;
             
             // 3. Rename card from 'draft' to realId in views
             v.card.dataset.id = realId;
             v.area.dataset.id = realId;
             views['message'].delete('draft');
             views['message'].set(realId, v);
             
             // Unhide card-actions and meta
             const actionsEl = v.card.querySelector('.card-actions');
             if (actionsEl) actionsEl.style.display = 'flex';
             const metaEl = v.card.querySelector('.meta');
             if (metaEl) metaEl.style.display = '';
             
             // 4. Update elements to show real card content and buttons
             v.label.onclick = (e) => { e.stopPropagation(); cycleMessageRole(realId); };
             v.label.style.fontStyle = 'normal';
             v.label.textContent = role;
             
             if (v.card.btnUp) v.card.btnUp.onclick = (e) => { e.stopPropagation(); moveMessage(realId, -1); };
             if (v.card.btnDown) v.card.btnDown.onclick = (e) => { e.stopPropagation(); moveMessage(realId, 1); };
             
             // Save to known values so normal modified listener works
             known.set(v.area, content);
           }
           
           scheduleRender(true);
         };
       }
     }

     if(v.card!==cursor) root.insertBefore(v.card,cursor);
     autosizeTextarea(v.area);
     cursor=v.card.nextSibling;
   }
   while(cursor){
     const next=cursor.nextSibling;
     cursor.remove();
     cursor=next;
   }
   
   if(!nodes.length){
     const e=document.createElement('div');e.className='empty';
     e.textContent=kind==='message'?`No messages. Add ${imStart('system')} and ${END} in source.`:'No Markdown code fences inside messages.';
     root.replaceChildren(e);
   }
   scrollEl.scrollTop=snap.top;
   scrollEl.scrollLeft=snap.left;
 }
function scheduleRender(force=false){
  renderForce = renderForce || force;
  if(frame && !force) return;
  if(frame && force){cancelAnimationFrame(frame);frame=0;}
  frame=requestAnimationFrame(()=>{
    frame=0;
    const forceNow=renderForce;renderForce=false;
    if(backend&&typeof backend.flush==='function') backend.flush();
    const text=backend.text();

    if(visiblePanels.has('source')&&document.activeElement!==source&&source.value!==text){
      const top=source.scrollTop,left=source.scrollLeft;
      source.value=text;
      source.scrollTop=top;source.scrollLeft=left;
      known.set(source,text);
    }

    const needsTree=forceNow||visiblePanels.has('messages')||visiblePanels.has('blocks')||visiblePanels.has('explorer');
    if(needsTree) syncTree();

    if(visiblePanels.has('messages')) renderList('message',tree.messages||[],messagesEl);
    if(visiblePanels.has('blocks')) renderBlocksPanel();

    renderKvHighlight();
    sourceInfo.textContent=`${text.length.toLocaleString()} chars`;
    messageInfo.textContent=`${(tree.messages||[]).length} items`;
    const referenceCount=(tree.images||[]).length+(tree.audios||[]).length+(tree.files||[]).length;
    const visibleBlockCount=typeof backend?.scan==='function'?backend.scan().length:(tree.blocks||[]).length;
    blockInfo.textContent=referenceCount
      ?`${visibleBlockCount} blocks · ${referenceCount} refs`
      :`${visibleBlockCount} items`;
    status.innerHTML=statusLine();

    if (visiblePanels.has('explorer') && window.ExplorerUI) {
      const activeId = window.ExplorerUI.activeMessageId;
      if (tree.messages.length > 0 && (!activeId || !tree.messages.find(m => m.id === activeId))) {
        window.ExplorerUI.setActiveMessage(tree.messages[tree.messages.length - 1].id);
      }
      const engine = window.ExplorerUI.getEngine();
      if (engine) {
        engine.reconcile(tree).then((changed) => { if (changed) window.ExplorerUI.refreshModes(); });
      }
    }
  });
}
source.addEventListener('beforeinput',()=>capture(source));
source.addEventListener('input',()=>{
  const d=diff(before.get(source)??known.get(source)??'',source.value);
  apply(d.start,d.end,d.inserted,source);
});

/* System benchmark: drives real backend, shared parser, and keyed card renderer */
const benchPanel=document.querySelector('#benchPanel'),benchButton=document.querySelector('#benchButton'),benchClose=document.querySelector('#benchClose'),benchRun=document.querySelector('#benchRun'),benchCase=document.querySelector('#benchCase'),benchSize=document.querySelector('#benchSize'),benchBatch=document.querySelector('#benchBatch'),benchOut=document.querySelector('#benchOut');
const nextFrame=()=>new Promise(resolve=>requestAnimationFrame(resolve));
function buildBenchMessage(index,lines=2){
  const body=Array.from({length:lines},(_,n)=>`line ${index}:${n} — parser payload`).join('\n');
  return `${imStart(index%2?'user':'system')}\nmessage ${index}\n\`\`\`js\n${body}\n\`\`\`\n${END}\n`;
}
function buildBenchDocument(count,lines=2){
  let text='';for(let i=0;i<count;i++)text+=buildBenchMessage(i,lines);return text;
}
async function settleBenchmark(){for(let i=0;i<3;i++)await nextFrame();}
function loadBenchmarkDocument(text){backend.reset(text);const live=backend.text();source.value=live;known.set(source,live);tree=emptyTree();scheduleRender(false);}
function verifyBenchmark(expectedMessages,expectedBlocks){
  syncTree();
  const messageCards=messagesEl.querySelectorAll('.card[data-kind="message"]').length, blockCards=blocksEl.querySelectorAll('.card[data-kind="block"]').length;
  const messagesVisible=visiblePanels.has('messages'), blocksVisible=visiblePanels.has('blocks');
  const ok=tree.messages.length===expectedMessages&&tree.blocks.length===expectedBlocks&&(!messagesVisible||messageCards===expectedMessages)&&(!blocksVisible||blockCards===expectedBlocks);
  return {ok,parsedMessages:tree.messages.length,parsedBlocks:tree.blocks.length,messages:messageCards,blocks:blockCards,messagesVisible,blocksVisible};
}
function percentile(values,p){if(!values.length)return 0;const ordered=[...values].sort((a,b)=>a-b);return ordered[Math.min(ordered.length-1,Math.floor(ordered.length*p))];}
async function runBenchmarkCase(kind,workload,size,batch){
  switchBackend(kind);
  loadBenchmarkDocument('');
  await settleBenchmark();
  const started=performance.now(),frames=[];
  let expectedMessages=0,expectedBlocks=0,operations=0;
  if(workload==='mount'){
    expectedMessages=Math.max(1,size);expectedBlocks=expectedMessages;
    loadBenchmarkDocument(buildBenchDocument(expectedMessages,Math.max(1,batch)));
    await settleBenchmark();
  } else if(workload==='stream'){
    expectedMessages=1;expectedBlocks=1;
    loadBenchmarkDocument(buildBenchDocument(1,2));
    await settleBenchmark();syncTree();
    const payload=Array.from({length:Math.max(1,size)},(_,i)=>String.fromCharCode(97+(i%26))).join('');
    for(let at=0;at<payload.length;at+=Math.max(1,batch)){
      const f=performance.now(),live=tree.blocks[0],chunk=payload.slice(at,at+Math.max(1,batch));
      if(!live){break;}
      if(typeof backend.editBlockBody==='function'){
        const rel=live.bodyEnd-live.bodyStart;
        backend.editBlockBody(live.id,rel,rel,chunk);
      }else{
        backend.applyEdit({start:live.bodyEnd,end:live.bodyEnd,inserted:chunk});
      }
      revision++;operations++;scheduleRender(false);await nextFrame();syncTree();
      frames.push(performance.now()-f);
    }
    await settleBenchmark();
  } else {
    expectedMessages=Math.max(1,size);expectedBlocks=expectedMessages;
    const per=Math.max(1,batch);
    for(let at=0;at<expectedMessages;at+=per){
      const f=performance.now();
      let addition='';for(let i=at;i<Math.min(expectedMessages,at+per);i++)addition+=buildBenchMessage(i,2);
      const end=backend.text().length;
      backend.applyEdit({start:end,end,inserted:addition});
      revision++;operations++;scheduleRender(false);await nextFrame();syncTree();
      frames.push(performance.now()-f);
    }
    await settleBenchmark();
  }
  const wall=performance.now()-started,check=verifyBenchmark(expectedMessages,expectedBlocks);
  check.expectedMessages=expectedMessages;check.expectedBlocks=expectedBlocks;
  const docStats=backend.document?{treeParses:backend.document.stats.treeParses,serializes:backend.document.stats.serializes}:null;
  return {name:backend.name,wall,operations,frames,check,chars:backend.text().length,kind,docStats};
}
function formatBenchmark(r){
  const p50=percentile(r.frames,.5),p95=percentile(r.frames,.95),max=percentile(r.frames,1);
  const avg=r.frames.length?r.frames.reduce((a,b)=>a+b,0)/r.frames.length:0;
  const status=r.check.ok?'✅ PASS':'❌ FAIL';
  const msgCards=r.check.messagesVisible?r.check.messages:'skipped';
  const blockCards=r.check.blocksVisible?r.check.blocks:'skipped';
  const docStats=r.docStats?`\n  doc parses : ${r.docStats.treeParses} serializes: ${r.docStats.serializes}`:'';
  return `[${r.name}] ${status}\n  total wall : ${r.wall.toFixed(1)} ms\n  source size: ${r.chars.toLocaleString()} chars\n  edit batches: ${r.operations}\n  frames: ${r.frames.length} | avg ${avg.toFixed(2)}ms p50 ${p50.toFixed(2)}ms p95 ${p95.toFixed(2)}ms max ${max.toFixed(2)}ms\n  parsed: ${r.check.parsedMessages}/${r.check.expectedMessages} messages, ${r.check.parsedBlocks}/${r.check.expectedBlocks} blocks\n  rendered cards: messages=${msgCards}, blocks=${blockCards}${docStats}\n`;
}
function formatComparison(results){
  if(!results.length)return '';
  const faster=results.reduce((a,b)=>a.wall<=b.wall?a:b);
  const slowest=results.reduce((a,b)=>a.wall>=b.wall?a:b);
  const ratio=slowest.wall/Math.max(1,faster.wall);
  const withFrames=results.filter(r=>r.frames&&r.frames.length);
  let out=`\n── Comparison ──\nFaster total wall: ${faster.name} (${ratio.toFixed(2)}x vs slowest)\n`;
  if(withFrames.length){
    const fp=withFrames.reduce((a,b)=>percentile(a.frames,.95)<=percentile(b.frames,.95)?a:b);
    const sp=withFrames.reduce((a,b)=>percentile(a.frames,.95)>=percentile(b.frames,.95)?a:b);
    out+=`Faster p95 frame: ${fp.name} ${(percentile(sp.frames,.95)/Math.max(1,percentile(fp.frames,.95))).toFixed(2)}x vs slowest\n`;
  }
  out+=`${results.every(r=>r.check.ok)?'✅ All backends produced correct topology':'❌ Validation failed'}\n`;
  return out;
}
function updateBenchLabels(){
  const stream=benchCase.value==='stream';
  document.querySelector('label[for="benchSize"]').textContent=stream?'Characters to stream':'Message count';
  document.querySelector('label[for="benchBatch"]').textContent=stream?'Characters per frame':benchCase.value==='mount'?'Code lines per message':'Messages per frame';
  if(stream&&Number(benchSize.value)<100) benchSize.value=3000;
  if(!stream&&Number(benchSize.value)>500) benchSize.value=40;
}
benchButton.addEventListener('click',()=>benchPanel.classList.toggle('hidden'));
benchClose.addEventListener('click',()=>benchPanel.classList.add('hidden'));
benchCase.addEventListener('change',updateBenchLabels);
updateBenchLabels();

benchRun.addEventListener('click',async()=>{
  const savedText=backend.text(),savedKind=backendKind,workload=benchCase.value,size=Math.max(1,parseInt(benchSize.value,10)||1),batch=Math.max(1,parseInt(benchBatch.value,10)||1);
  const kinds=['message','piece','slot'];
  benchRun.disabled=true;
  benchRun.textContent='⏳ RUNNING...';
  benchOut.textContent=`Running ${workload} through MessageStore + PieceTable + SyncPump...\nWorkload: ${workload} size=${size} batch=${batch}\nPanels: ${[...visiblePanels].join(', ')||'none'}\n\n`;
  const results=[];
  try{
    for(const kind of kinds){
      const result=await runBenchmarkCase(kind,workload,size,batch);
      results.push(result);
      benchOut.textContent+=formatBenchmark(result);
      benchOut.scrollTop=benchOut.scrollHeight;
      await new Promise(r=>setTimeout(r,80));
    }
    benchOut.textContent+=formatComparison(results);
    benchOut.textContent+=`\nHidden panels are intentionally skipped in v60 timings.\n`;
    benchOut.scrollTop=benchOut.scrollHeight;
  }catch(error){
    benchOut.textContent+=`ERROR: ${error.message||error}\n${error.stack||''}\n`;
  }finally{
    switchBackend(savedKind);
    loadBenchmarkDocument(savedText);
    await settleBenchmark();
    benchRun.disabled=false;
    benchRun.textContent='▶ RUN SYSTEM BENCHMARK (ALL)';
  }
});

document.querySelector('#reset').addEventListener('click',()=>{
  backend.reset(SAMPLE);
  kvClear();
  const text=backend.text();
  source.value=text;
  known.set(source,text);
  tree=emptyTree();
  scheduleRender(true);
});
backendButtons.forEach(b=>b.addEventListener('click',()=>switchBackend(b.dataset.backend)));
document.querySelector('#llmModels')?.addEventListener('click',()=>{llmDiscoverModels();});
document.querySelector('#llmSend')?.addEventListener('click',()=>{llmSendCurrentChat();});
document.querySelector('#checkFiles')?.addEventListener('click',()=>{checkLinkedFileChanges();});
document.querySelector('#kvImagine')?.addEventListener('click',()=>{kvMarkInferred('imagined KV cache');});
document.querySelector('#msgNewBtn')?.addEventListener('click',msgSpawnNew);
document.querySelector('#msgOpenBtn')?.addEventListener('click',importNoteFile);
document.querySelector('#jsLocalApiBtn')?.addEventListener('click',jsLocalApiAction);
document.querySelector('#jsOnlineApiBtn')?.addEventListener('click',jsOnlineApiAction);
document.querySelector('#jsConfigApiBtn')?.addEventListener('click',jsConfigApiAction);
document.querySelector('#jsClearVirtualBtn')?.addEventListener('click',jsClearVirtualAction);

// Set up long-press for panel toggles
panelButtons.forEach(btn => {
  let timer = null;
  let isLongPress = false;
  
  function startPress(e) {
    isLongPress = false;
    timer = setTimeout(() => {
      isLongPress = true;
      const panel = btn.dataset.panel;
      visiblePanels.clear();
      visiblePanels.add(panel);
      updatePanesLayout();
      scheduleRender(true);
    }, 250); // 250 ms threshold
  }
  
  function endPress(e) {
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
    if (!isLongPress) {
      togglePanel(btn.dataset.panel);
    }
    isLongPress = false;
  }
  
  function cancelPress(e) {
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
    isLongPress = false;
  }

  btn.addEventListener('mousedown', startPress);
  btn.addEventListener('mouseup', endPress);
  btn.addEventListener('mouseleave', cancelPress);
  
  // Touch support
  btn.addEventListener('touchstart', (e) => {
    startPress(e);
  }, { passive: true });
  btn.addEventListener('touchend', (e) => {
    endPress(e);
  }, { passive: true });
  btn.addEventListener('touchcancel', cancelPress, { passive: true });
});

// Expose functions for explorer ui
window.appGetTree = () => tree;
window.renderBlocksPanel = renderBlocksPanel;
window.appGetBackend = () => backend;
window.appGetLlm = () => llm;
window.appScheduleRender = scheduleRender;
window.appSyncTree = () => { syncTree(); };
window.appKvTracker = () => kvTracker;
window.appKvMarkInferred = (reason='marked') => kvMarkInferred(reason);

// Initialize
updatePanesLayout();
switchBackend('message');

if (window.ExplorerUI) {
  window.ExplorerUI.init().then(() => {
    if (tree.messages.length > 0) {
      window.ExplorerUI.setActiveMessage(tree.messages[tree.messages.length - 1].id);
    }
  });
}

// ── Stress test integration (inside the IIFE) ─────────────
async function runJsStress() {
  const benchPanel = document.querySelector('#benchPanel');
  const benchOut = document.querySelector('#benchOut');
  const stressBtn = document.querySelector('#stressButton');
  if (!benchPanel) return;

  const scale = 1;
  const scenario = buildFullScenario(scale);
  const stressButtonLabel = `▶ STRESS TEST (${scenario.label.toUpperCase()})`;

  benchPanel.classList.remove('hidden');
  stressBtn.disabled = true;
  stressBtn.textContent = '⏳ STRESS RUNNING...';
  benchOut.textContent = `Starting compact rust_88 ${scenario.label} stress — visual GUI updates on all backends...\n`;
  await new Promise(r => setTimeout(r, 30));

  const kinds = ['message', 'piece', 'slot'];
  const results = [];

  for (const kind of kinds) {
    switchBackend(kind);
    await new Promise(r => setTimeout(r, 40));

    benchOut.textContent += `\n[Stress — backend: ${kind}]\n`;
    benchOut.scrollTop = benchOut.scrollHeight;

    const t0 = performance.now();
    let edits = 0;
    const operationErrors = [];

    // Apply Load first
    if (scenario.ops.length && scenario.ops[0].type === 'Load') {
      backend.reset(scenario.ops[0].text);
      source.value = backend.text();
      source.dispatchEvent(new Event('input'));
      scheduleRender(true);
      edits++;
    }

    const ref = new RefModel();
    ref.apply(scenario.ops[0]);

    for (let i = 1; i < scenario.ops.length; i++) {
      const op = scenario.ops[i];

      try {
        if (op.type === 'AppendMessage') {
          // Keep the GUI scenario identical to rust_88: append one serialized
          // ChatML turn through the backend's normal structural edit path.
          // The previous message-backend branch fabricated an ID and tried to
          // edit a message that did not exist, silently dropping every append.
          const current = backend.text();
          const prefix = !current || current.endsWith('\n') ? '' : '\n';
          const content = op.content || '';
          const body = !content || content.endsWith('\n') ? content : content + '\n';
          const addition = `${prefix}${imStart(op.role)}\n${body}${END}\n`;
          const len = current.length;
          backend.applyEdit({ start: len, end: len, inserted: addition });
        } else if (op.type === 'StreamIntoLast') {
          const chunks = op.chunks || [];
          for (const chunk of chunks) {
            const text = backend.text();
            const treeNow = parse(text);
            const msgs = treeNow.messages || [];
            if (msgs.length) {
              const last = msgs[msgs.length - 1];
              const bodyEnd = last.bodyEnd || text.length;
              backend.applyEdit({ start: bodyEnd, end: bodyEnd, inserted: chunk });
            } else {
              backend.applyEdit({ start: text.length, end: text.length, inserted: chunk });
            }
            edits++;
            await new Promise(r => setTimeout(r, 6));
            source.value = backend.text();
            source.dispatchEvent(new Event('input'));
            scheduleRender(false);
          }
          ref.apply(op);
          continue;
        } else if (op.type === 'EditMessage') {
          const text = backend.text();
          const treeNow = parse(text);
          const msgs = treeNow.messages || [];
          if (op.index < msgs.length) {
            const msg = msgs[op.index];
            const bodyStart = msg.bodyStart || 0;
            const body = text.slice(bodyStart, msg.bodyEnd || text.length);
            const at = Math.min(op.at || 0, body.length);
            if (typeof backend.editMessageContent === 'function') {
              backend.editMessageContent(msg.id, at, at, op.text || '');
            } else {
              backend.applyEdit({ start: bodyStart + at, end: bodyStart + at, inserted: op.text || '' });
            }
          }
        } else if (op.type === 'EditBlockBody') {
          const blocks = (typeof backend.scan === 'function' ? backend.scan() : []) || [];
          if (op.index < blocks.length) {
            const b = blocks[op.index];
            const bs = b.bodyStart || 0;
            const at = Math.min(op.at || 0, (b.bodyEnd || 0) - bs);
            if (typeof backend.editBlockBody === 'function') {
              backend.editBlockBody(b.id || `b:${op.index}`, at, at, op.text || '');
            } else {
              backend.applyEdit({ start: bs + at, end: bs + at, inserted: op.text || '' });
            }
          }
        } else if (op.type === 'MoveMessage') {
          const text = backend.text();
          const treeNow = parse(text);
          const msgs = treeNow.messages || [];
          if (op.index < msgs.length) moveMessage(msgs[op.index].id, op.by || 1);
        } else if (op.type === 'DeleteMessage') {
          const text = backend.text();
          const treeNow = parse(text);
          const msgs = treeNow.messages || [];
          if (op.index < msgs.length) await deleteMessage(msgs[op.index].id);
        } else if (op.type === 'Load') {
          backend.reset(op.text);
        }
      } catch (e) {
        operationErrors.push({ opIndex: i, op: op.type, error: String(e?.stack || e) });
        console.warn('stress op error', op.type, e);
      }

      edits++;
      ref.apply(op);

      // Visual update like py_77
      await new Promise(r => setTimeout(r, 12));
      const currentText = backend.text();
      if (visiblePanels.has('source')) {
        const top = source.scrollTop, left = source.scrollLeft;
        source.value = currentText;
        source.scrollTop = top; source.scrollLeft = left;
      }
      source.dispatchEvent(new Event('input'));
      scheduleRender(true);

      if (edits % 3 === 0) {
        benchOut.textContent = benchOut.textContent.replace(/\.\.\.\n$/, `  op ${i + 1}/${scenario.ops.length} edits=${edits} ...\n`);
        benchOut.scrollTop = benchOut.scrollHeight;
      }
    }

    const wall = performance.now() - t0;
    const finalText = backend.text();
    const expected = ref.serialize();
    const pass = finalText === expected && operationErrors.length === 0;
    let failure = null;
    if (!pass) {
      const limit = Math.min(finalText.length, expected.length);
      let mismatch = 0;
      while (mismatch < limit && finalText[mismatch] === expected[mismatch]) mismatch++;
      const expectedTree = parse(expected);
      const actualTree = parse(finalText);
      failure = {
        mismatch,
        expectedChars: expected.length,
        actualChars: finalText.length,
        expectedMessages: (expectedTree.messages || []).length,
        actualMessages: (actualTree.messages || []).length,
        expectedBlocks: (expectedTree.blocks || []).length,
        actualBlocks: (actualTree.blocks || []).length,
        expectedSnippet: expected.slice(mismatch, mismatch + 100),
        actualSnippet: finalText.slice(mismatch, mismatch + 100),
        diagnostics: actualTree.diagnostics || [],
        operationErrors,
      };
    }

    const outLine = `[Stress — ${scenario.label}] kind=${kind} wall=${wall.toFixed(1)}ms edits=${edits} PASS=${pass ? '✓' : '✗'}\n`;
    benchOut.textContent += outLine;
    if (failure) {
      benchOut.textContent += `  failure: mismatch=${failure.mismatch}, chars ${failure.expectedChars}/${failure.actualChars}, ` +
        `messages ${failure.expectedMessages}/${failure.actualMessages}, blocks ${failure.expectedBlocks}/${failure.actualBlocks}\n`;
      benchOut.textContent += `  expected: ${JSON.stringify(failure.expectedSnippet)}\n`;
      benchOut.textContent += `  actual:   ${JSON.stringify(failure.actualSnippet)}\n`;
      if (failure.diagnostics.length) benchOut.textContent += `  diagnostics: ${failure.diagnostics.join(' · ')}\n`;
      if (failure.operationErrors.length) benchOut.textContent += `  operation errors: ${JSON.stringify(failure.operationErrors)}\n`;
    }
    benchOut.scrollTop = benchOut.scrollHeight;
    results.push({ kind, wall, pass, edits, failure });
    await new Promise(r => setTimeout(r, 80));
  }

  if (results.length) {
    const fastest = results.reduce((a, b) => a.wall <= b.wall ? a : b);
    const slowest = results.reduce((a, b) => a.wall >= b.wall ? a : b);
    const ratio = slowest.wall / Math.max(1, fastest.wall);
    benchOut.textContent += `\n==> faster total wall : ${fastest.kind} (${ratio.toFixed(2)}x vs slowest)\n`;
    for (const r of results) {
      benchOut.textContent += `==> ${r.kind} correctness: ${r.pass ? 'all-pass' : 'FAIL'}\n`;
    }
  }

  benchOut.textContent += `\n✓ Stress complete — GUI updated progressively (typing, reorder, delete, stream visible).\nDocument left in final state.\n`;
  benchOut.scrollTop = benchOut.scrollHeight;

  stressBtn.disabled = false;
  stressBtn.textContent = stressButtonLabel;
}

document.querySelector('#stressButton')?.addEventListener('click', () => {
  runJsStress();
});

})();
