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
const panesEl=document.querySelector('#panes');
const status=document.querySelector('#status'),sourceInfo=document.querySelector('#sourceInfo'),messageInfo=document.querySelector('#messageInfo'),blockInfo=document.querySelector('#blockInfo');
const backendButtons=[...document.querySelectorAll('[data-backend]')];
const panelButtons=[...document.querySelectorAll('#panelToggles [data-panel]')];
const views={message:new Map(),block:new Map()};
let backendKind='piece',backend=null,tree={messages:[],blocks:[],diagnostics:[]},before=new WeakMap(),known=new WeakMap(),revision=0,frame=0;

// Panel visibility state: all visible initially
const visiblePanels=new Set(['source','messages','blocks','explorer']);

// Expanded/collapsed states
const collapsedCards = new Set();

// Inject custom collapse styling
const customStyle = document.createElement('style');
customStyle.textContent = `
  .card.collapsed textarea {
    display: none !important;
  }
`;
document.head.appendChild(customStyle);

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
}

function makeBackend(kind){return kind==='slot'?new SlotBackend():new PieceTextBackend();}
function switchBackend(kind){
  if(backend&&kind===backendKind) return;
  const text=backend?backend.text():SAMPLE;
  backendKind=kind;
  backend=makeBackend(kind);
  backend.reset(text);
  backendButtons.forEach(b=>b.classList.toggle('active',b.dataset.backend===kind));
  const nameEl=document.querySelector('#backendName');
  if(nameEl) nameEl.textContent=backend.name;
  tree={messages:[],blocks:[],diagnostics:[]};
  source.value=text;
  known.set(source,text);
  
  if (window.ExplorerUI) {
    const engine = window.ExplorerUI.getEngine();
    if (engine) {
      engine.backend = backend;
    }
  }
  
  scheduleRender();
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
function apply(start,end,inserted,origin){backend.applyEdit({start,end,inserted});revision++;known.set(origin,origin.value);scheduleRender();}

function cycleMessageRole(messageId) {
  window.appSyncTree();
  const msgs = tree.messages || [];
  const msg = msgs.find(m => m.id === messageId);
  if (!msg) return;
  const current = msg.role || "";
  const roles = ['system', 'user', 'assistant'];
  let idx = roles.indexOf(current);
  const newRole = roles[(idx + 1) % roles.length];
  
  const text = backend.text();
  const openStart = parseInt(msg.openStart, 10);
  const openEnd = parseInt(msg.openEnd, 10);
  const line = text.slice(openStart, openEnd);
  const startMarker = START;
  const after = startMarker.length;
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
    if (engine) {
      engine.store.rename_message(messageId, newId).then(() => {
        window.ExplorerUI.refreshModes();
      });
    }
  }

  backend.applyEdit({ start: roleStart, end: roleEnd, inserted: newRole });
  revision++;
  scheduleRender();
}

function moveMessage(messageId, direction) {
  window.appSyncTree();
  const msgs = tree.messages || [];
  const index = msgs.findIndex(m => m.id === messageId);
  if (index === -1) return;
  const other = index + direction;
  if (other < 0 || other >= msgs.length) return;
  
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
  if (a.end > b.start) {
    console.error("cannot reorder: malformed message spans");
    return;
  }
  
  const between = text.slice(a.end, b.start);
  const swapped = text.slice(b.start, b.end) + between + text.slice(a.start, a.end);
  
  backend.applyEdit({ start: a.start, end: b.end, inserted: swapped });
  revision++;
  
  scheduleRender();
}

function deleteMessage(messageId) {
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

    const text = backend.text();
    const start = parseInt(msg.openStart, 10);
    let end = msg.closed ? parseInt(msg.closeEnd, 10) : parseInt(msg.bodyEnd, 10);
    while (end < text.length && text[end] === "\n") {
      end++;
    }

    backend.applyEdit({ start: start, end: end, inserted: "" });
    revision++;
    
    if (window.ExplorerUI && window.ExplorerUI.activeMessageId === messageId) {
      window.ExplorerUI.activeMessageId = null;
    }
    
    scheduleRender();
    if (window.ExplorerUI) {
      setTimeout(() => window.ExplorerUI.refreshModes(), 100);
    }
  };
  
  performDelete();
}

function makeCard(kind,n){
  const card=document.createElement('section'),head=document.createElement('header'),tag=document.createElement('span'),label=document.createElement('span'),meta=document.createElement('span'),area=document.createElement('textarea');
  card.className='card';card.dataset.id=n.id;head.className='card-head';tag.className='tag';meta.className='meta';
  
  if (collapsedCards.has(n.id)) {
    card.classList.add('collapsed');
  }

  // Collapse toggle caret
  const collapseToggle = document.createElement('span');
  collapseToggle.className = 'card-collapse-toggle';
  collapseToggle.textContent = collapsedCards.has(n.id) ? '▸' : '▼';
  collapseToggle.style.cursor = 'pointer';
  collapseToggle.style.marginRight = '6px';
  collapseToggle.style.fontWeight = 'bold';
  collapseToggle.style.color = 'var(--muted)';
  collapseToggle.addEventListener('click', (e) => {
    e.stopPropagation();
    if (collapsedCards.has(n.id)) {
      collapsedCards.delete(n.id);
      collapseToggle.textContent = '▼';
      card.classList.remove('collapsed');
    } else {
      collapsedCards.add(n.id);
      collapseToggle.textContent = '▸';
      card.classList.add('collapsed');
    }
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

    actions.append(btnUp, btnDown, btnDelete);
    head.append(actions);

    card.btnUp = btnUp;
    card.btnDown = btnDown;
  }

  area.spellcheck=false;area.wrap='off';area.dataset.kind=kind;area.dataset.id=n.id;
  area.addEventListener('beforeinput',()=>capture(area));
  area.addEventListener('input',()=>{
    const live=node(kind,area.dataset.id);
    if(!live) return;
    const d=diff(before.get(area)??known.get(area)??'',area.value);
    apply(live.bodyStart+d.start,live.bodyStart+d.end,d.inserted,area);
    
    if (kind === 'message' && card.mediaContainer) {
      window.MediaRenderer.renderMessageMedia(n.id, card.mediaContainer, area.value);
    }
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
  
  if (kind === 'message') {
    const mediaContainer = document.createElement('div');
    mediaContainer.className = 'card-media-container';
    mediaContainer.style.display = 'none';
    card.append(mediaContainer);
    card.mediaContainer = mediaContainer;
  }

  return{card,label,meta,area};
}

function blockFenceLabel(n){
  const title=(n.title||'').trim();
  return title&&title!=='plain text'?`\`\`\`${title}`:'```';
}
function blockCardLabel(n){
  const name=(n.name&&!n.unnamed)?n.name:(n.name||'Unnamed block');
  return `${name}  ${blockFenceLabel(n)}`;
}
function renderList(kind,nodes,root){
  const map=views[kind],ids=new Set(nodes.map(n=>n.id));
  for(const[id,v]of map) if(!ids.has(id)){
    if (kind === 'message') {
      window.MediaRenderer.clearMediaUrls(id);
    }
    v.card.remove();
    map.delete(id);
  }
  root.querySelector('.empty')?.remove();
  let cursor=root.firstChild;
  let idx = 0;
  for(const n of nodes){
    let v=map.get(n.id);
    if(!v){v=makeCard(kind,n);map.set(n.id,v);}
    
    // Enable/disable move buttons based on position in nodes
    if (kind === 'message') {
      if (v.card.btnUp) v.card.btnUp.disabled = (idx === 0);
      if (v.card.btnDown) v.card.btnDown.disabled = (idx === nodes.length - 1);
    }
    idx++;

    v.label.textContent=kind==='message'?n.role:blockCardLabel(n);
    v.meta.textContent=n.closed===false?'UNFINISHED':`${n.bodyStart}:${n.bodyEnd}`;
    const body=backend.text().slice(n.bodyStart,n.bodyEnd);
    if(document.activeElement!==v.area&&v.area.value!==body) v.area.value=body;
    known.set(v.area,v.area.value);
    
    if (kind === 'message' && v.card.mediaContainer) {
      window.MediaRenderer.renderMessageMedia(n.id, v.card.mediaContainer, body);
    }

    if(v.card!==cursor) root.insertBefore(v.card,cursor);
    cursor=v.card.nextSibling;
  }
  if(!nodes.length){
    const e=document.createElement('div');e.className='empty';
    e.textContent=kind==='message'?`No messages. Add ${imStart('system')} and ${END} in source.`:'No Markdown code fences inside messages.';
    root.replaceChildren(e);
  }
}
function scheduleRender(){
  if(frame) return;
  frame=requestAnimationFrame(()=>{
    frame=0;
    backend.flush();
    const text=backend.text(),old=tree;
    tree=parse(text,old);
    if(document.activeElement!==source&&source.value!==text){
      const top=source.scrollTop,left=source.scrollLeft;
      source.value=text;
      source.scrollTop=top;source.scrollLeft=left;
    }
    renderList('message',tree.messages,messagesEl);
    renderList('block',tree.blocks,blocksEl);
    sourceInfo.textContent=`${text.length.toLocaleString()} chars`;
    messageInfo.textContent=`${tree.messages.length} items`;
    blockInfo.textContent=`${tree.blocks.length} items`;
    status.innerHTML=tree.diagnostics.length?`<span class="bad">${tree.diagnostics.join(' · ')}</span>`:`revision ${revision} · parser shared · ${backendKind==='slot'?'queued sync':'direct sync'} · panels: ${[...visiblePanels].join(',')}`;
    
    // Auto-select active message if none chosen
    if (window.ExplorerUI) {
      const activeId = window.ExplorerUI.activeMessageId;
      if (tree.messages.length > 0 && (!activeId || !tree.messages.find(m => m.id === activeId))) {
        window.ExplorerUI.setActiveMessage(tree.messages[tree.messages.length - 1].id);
      }
      
      const engine = window.ExplorerUI.getEngine();
      if (engine) {
        engine.reconcile(tree).then((changed) => {
          if (changed) {
            window.ExplorerUI.refreshModes();
          }
        });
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
function loadBenchmarkDocument(text){backend.reset(text);source.value=text;known.set(source,text);tree={messages:[],blocks:[],diagnostics:[]};scheduleRender();}
function verifyBenchmark(expectedMessages,expectedBlocks){
  const cards={messages:messagesEl.querySelectorAll('.card').length,blocks:blocksEl.querySelectorAll('.card').length};
  return {ok:tree.messages.length===expectedMessages&&tree.blocks.length===expectedBlocks&&cards.messages===expectedMessages&&cards.blocks===expectedBlocks,parsedMessages:tree.messages.length,parsedBlocks:tree.blocks.length,...cards};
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
    await settleBenchmark();
    const payload=Array.from({length:Math.max(1,size)},(_,i)=>String.fromCharCode(97+(i%26))).join('');
    for(let at=0;at<payload.length;at+=Math.max(1,batch)){
      const f=performance.now(),live=tree.blocks[0],chunk=payload.slice(at,at+Math.max(1,batch));
      if(!live){break;}
      backend.applyEdit({start:live.bodyEnd,end:live.bodyEnd,inserted:chunk});
      revision++;operations++;scheduleRender();await nextFrame();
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
      revision++;operations++;scheduleRender();await nextFrame();
      frames.push(performance.now()-f);
    }
    await settleBenchmark();
  }
  const wall=performance.now()-started,check=verifyBenchmark(expectedMessages,expectedBlocks);
  return {name:backend.name,wall,operations,frames,check,chars:backend.text().length,kind};
}
function formatBenchmark(r){
  const p50=percentile(r.frames,.5),p95=percentile(r.frames,.95),max=percentile(r.frames,1);
  const avg=r.frames.length?r.frames.reduce((a,b)=>a+b,0)/r.frames.length:0;
  const status=r.check.ok?'✅ PASS':'❌ FAIL';
  return `[${r.name}] ${status}\n  total wall : ${r.wall.toFixed(1)} ms\n  source size: ${r.chars.toLocaleString()} chars\n  edit batches: ${r.operations}\n  frames: ${r.frames.length} | avg ${avg.toFixed(2)}ms p50 ${p50.toFixed(2)}ms p95 ${p95.toFixed(2)}ms max ${max.toFixed(2)}ms\n  parser/cards: ${r.check.parsedMessages}/${r.check.messages} messages, ${r.check.parsedBlocks}/${r.check.blocks} blocks\n`;
}
function formatComparison(direct,pumped){
  const faster=direct.wall<=pumped.wall?direct:pumped;
  const ratio=Math.max(direct.wall,pumped.wall)/Math.max(1,Math.min(direct.wall,pumped.wall));
  const p95Direct=percentile(direct.frames,.95), p95Pumped=percentile(pumped.frames,.95);
  const fasterP95=p95Direct<=p95Pumped?direct:pumped;
  const ratioP95=Math.max(p95Direct,p95Pumped)/Math.max(1,Math.min(p95Direct,p95Pumped));
  return `\n── Comparison ──\nFaster total wall: ${faster.name} (${ratio.toFixed(2)}x)\nFaster p95 frame: ${fasterP95.name} (${ratioP95.toFixed(2)}x)\n${direct.check.ok&&pumped.check.ok?'✅ Both backends produced correct topology':'❌ Validation failed'}\n`;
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
  benchRun.disabled=true;
  benchRun.textContent='⏳ RUNNING...';
  benchOut.textContent=`Running ${workload} through backend + parser + mounted cards...\nWorkload: ${workload} size=${size} batch=${batch}\n\n`;
  try{
    const direct=await runBenchmarkCase('piece',workload,size,batch);
    benchOut.textContent+=formatBenchmark(direct);
    benchOut.scrollTop=benchOut.scrollHeight;
    await new Promise(r=>setTimeout(r,100));
    const pumped=await runBenchmarkCase('slot',workload,size,batch);
    benchOut.textContent+=formatBenchmark(pumped);
    benchOut.textContent+=formatComparison(direct,pumped);
    benchOut.textContent+=`\nPanels: ${[...visiblePanels].join(', ')} | Backend shared parser ensures identical topology\n`;
    benchOut.scrollTop=benchOut.scrollHeight;
  }catch(error){
    benchOut.textContent+=`ERROR: ${error.message||error}\n${error.stack||''}\n`;
  }finally{
    switchBackend(savedKind);
    loadBenchmarkDocument(savedText);
    await settleBenchmark();
    benchRun.disabled=false;
    benchRun.textContent='▶ RUN SYSTEM BENCHMARK (BOTH)';
  }
});

document.querySelector('#reset').addEventListener('click',()=>{
  backend.reset(SAMPLE);
  source.value=SAMPLE;
  known.set(source,SAMPLE);
  tree={messages:[],blocks:[],diagnostics:[]};
  scheduleRender();
});
backendButtons.forEach(b=>b.addEventListener('click',()=>switchBackend(b.dataset.backend)));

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
window.appGetBackend = () => backend;
window.appScheduleRender = scheduleRender;
window.appSyncTree = () => {
  tree = parse(backend.text(), tree);
};

// Initialize
updatePanesLayout();
switchBackend('piece');

if (window.ExplorerUI) {
  window.ExplorerUI.init().then(() => {
    if (tree.messages.length > 0) {
      window.ExplorerUI.setActiveMessage(tree.messages[tree.messages.length - 1].id);
    }
  });
}
})();
