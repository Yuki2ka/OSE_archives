/* Shared, backend-independent ChatML + Markdown-fence parser (v70).
 *
 * v70 additions (parity with py_70/src/chatml_parser.py):
 *   - the tree now carries `images`, `audios`, and `files` reference arrays,
 *     each with IDs kept stable across edits via the previous tree;
 *   - message identity still uses a synchronous body digest so reordering and
 *     deletion keep cards, attachments, and projections attached.
 *
 * Digest choice: FNV-1a.  It is not a cryptographic hash and does not need to
 * be — it only distinguishes message bodies inside one live session.  It is
 * the fastest option available synchronously in a browser (crypto.subtle is
 * async and therefore unusable from this hot, synchronous parse path).  The
 * Python and Rust ports use their own fastest local choice for the same
 * reason; digests are never compared across implementations.
 */
(() => {
'use strict';
const LT=String.fromCharCode(60), BAR=String.fromCharCode(124);
const START=LT+BAR+'im_start'+BAR+'>', END=LT+BAR+'im_end'+BAR+'>';

function linesOf(text){const out=[];let start=0;while(start<=text.length){const nl=text.indexOf('\n',start),end=nl<0?text.length:nl;out.push({start,end,next:nl<0?text.length:nl+1,text:text.slice(start,end)});if(nl<0)break;start=nl+1;}return out;}
const fenceRe = /^\s*(`{3,}|~{3,})(.*)$/;
function fenceMatch(line){return line.match(fenceRe);}
function isBareFence(line){const m=fenceMatch(line);return !!m&&m[2].trim()==='';}
function previousBlockName(lines,lineIndex,message){
 const prev=lines[lineIndex-1];
 if(!prev||prev.start<message.bodyStart)return {name:'Unnamed block',unnamed:true};
 const candidate=prev.text.trim();
 if(!candidate||isBareFence(candidate))return {name:'Unnamed block',unnamed:true};
 return {name:candidate,unnamed:false};
}

function fnv1a(str) {
  let h = 0x811c9dc5;
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(16);
}

function parseChatML(text, previous={messages:[]}){
 const result={messages:[],blocks:[],images:[],audios:[],files:[],diagnostics:[]};
 const old=new Map();
 const oldByBody=new Map(); // digest -> array of ids

 // A role and its ordinal are presentation metadata, not identity.  Keep cards,
 // file links, and editor widgets attached when a role is renamed or whole
 // messages are reordered: match the previous body digest first, and fall back
 // to role/ordinal only for genuinely new or edited messages.
 for(const m of previous.messages||[]) {
   old.set(`${m.role}|${m.ordinal}`, m.id);
   if (m.bodyDigest) {
     if (!oldByBody.has(m.bodyDigest)) {
       oldByBody.set(m.bodyDigest, []);
     }
     oldByBody.get(m.bodyDigest).push(m.id);
   }
 }

 const usedOldIds = new Set();
 const lines=linesOf(text), roles=new Map();let active=null;

 for(const line of lines){
  if(line.text.startsWith(START)){
   if(active){active.bodyEnd=line.start;result.messages.push(active);result.diagnostics.push(`unclosed ${active.role}`);}
   const role=line.text.slice(START.length).trim()||'unnamed',ordinal=roles.get(role)||0;roles.set(role,ordinal+1);
   active={id:'',role,ordinal,openStart:line.start,openEnd:line.next,bodyStart:line.next,bodyEnd:text.length,closed:false};
   continue;
  }
  if(line.text.startsWith(END)&&line.text.slice(END.length).trim()===''){
   if(!active){result.diagnostics.push(`stray message end at ${line.start}`);continue;}
   active.bodyEnd=line.start;active.closeStart=line.start;active.closeEnd=line.next;active.closed=true;result.messages.push(active);active=null;
  }
 }
 if(active){result.messages.push(active);result.diagnostics.push(`unclosed ${active.role}`);}

 // Assign identities only after each body span is known.  A digest survives a
 // role change and a whole-message move.  Consume candidates once so duplicate
 // bodies still receive distinct, deterministic identities.
 for(const message of result.messages) {
   const body = text.slice(message.bodyStart, message.bodyEnd);
   const digest = fnv1a(body);
   message.bodyDigest = digest;

   let msgId = '';
   const candidates = oldByBody.get(digest) || [];
   for (const candidate of candidates) {
     if (candidate && !usedOldIds.has(candidate)) {
       msgId = candidate;
       break;
     }
   }
   if (!msgId) {
     const fallback = old.get(`${message.role}|${message.ordinal}`);
     if (fallback && !usedOldIds.has(fallback)) {
       msgId = fallback;
     }
   }
   if (!msgId) {
     msgId = `m:${message.role}:${message.ordinal}`;
   }
   message.id = msgId;
   usedOldIds.add(msgId);
 }

 for(const message of result.messages){let fence=null,index=0;for(let lineIndex=0;lineIndex<lines.length;lineIndex++){const line=lines[lineIndex];if(line.start<message.bodyStart||line.start>=message.bodyEnd)continue;const m=fenceMatch(line.text);if(!m)continue;if(!fence){const named=previousBlockName(lines,lineIndex,message);fence={mark:m[1][0],length:m[1].length,openStart:line.start,openEnd:line.next,bodyStart:line.next,title:m[2].trim()||'plain text',name:named.name,unnamed:named.unnamed,index:index++};continue;}if(m[1][0]===fence.mark&&m[1].length>=fence.length){let bodyEnd=line.start;if(bodyEnd>fence.bodyStart&&text[bodyEnd-1]==='\n')bodyEnd--;result.blocks.push({...fence,id:`${message.id}:b:${fence.index}`,messageId:message.id,messageRole:message.role,bodyEnd,closeStart:line.start,closeEnd:line.next,closed:true});fence=null;}}
  if(fence){result.blocks.push({...fence,id:`${message.id}:b:${fence.index}`,messageId:message.id,messageRole:message.role,bodyEnd:message.bodyEnd,closed:false});result.diagnostics.push(`unclosed code fence in ${message.role}`);}
 }

 // Media and file references are discovered over the whole document so their
 // offsets are absolute, then attributed to the message that contains them.
 const images=window.ImageReferenceParser, audios=window.AudioReferenceParser, files=window.PathReferenceParser;
 if(images) result.images=images.assignStableImageIds(previous.images||[],images.findImageReferences(text,result.messages));
 if(audios) result.audios=audios.assignStableAudioIds(previous.audios||[],audios.findAudioReferences(text,result.messages));
 if(files) result.files=files.assignStableFileIds(previous.files||[],files.findFileReferences(text,result.messages));

 return result;
}

/* Backend-independent comparison shape used by the cross-language benchmarks.
 * It deliberately excludes IDs and digests, which are per-implementation. */
function semanticShape(tree){
 return {
  messages:(tree.messages||[]).map(m=>({role:m.role,closed:!!m.closed,bodyStart:m.bodyStart,bodyEnd:m.bodyEnd})),
  blocks:(tree.blocks||[]).map(b=>({messageRole:b.messageRole,title:b.title,closed:!!b.closed,bodyStart:b.bodyStart,bodyEnd:b.bodyEnd})),
  diagnostics:[...(tree.diagnostics||[])],
 };
}

window.ChatMLSyntax={START,END,parse:parseChatML,semanticShape,fnv1a};
})();
