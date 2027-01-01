/* Shared, backend-independent ChatML + Markdown-fence parser.
 * Updated with synchronous FNV-1a digest stable ID assignment to support exact reordering and deletion parity.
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
 const result={messages:[],blocks:[],diagnostics:[]};
 const old=new Map();
 const oldByBody=new Map(); // digest -> array of ids
 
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
 
 // Assign stable message identities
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
 return result;
}
window.ChatMLSyntax={START,END,parse:parseChatML};
})();
