/* Shared, backend-independent ChatML + Markdown-fence parser. */
(() => {
'use strict';
const LT=String.fromCharCode(60), BAR=String.fromCharCode(124);
const START=LT+BAR+'im_start'+BAR+'>', END=LT+BAR+'im_end'+BAR+'>';
function linesOf(text){const out=[];let start=0;while(start<=text.length){const nl=text.indexOf('\n',start),end=nl<0?text.length:nl;out.push({start,end,next:nl<0?text.length:nl+1,text:text.slice(start,end)});if(nl<0)break;start=nl+1;}return out;}
function parseChatML(text, previous={messages:[]}){
 const result={messages:[],blocks:[],diagnostics:[]}, old=new Map();
 for(const m of previous.messages||[])old.set(`${m.role}|${m.ordinal}`,m.id);
 const lines=linesOf(text), roles=new Map();let active=null;
 const startRE=/^<\|im_start\|>(.*)$/, endRE=/^<\|im_end\|>\s*$/;
 for(const line of lines){const match=line.text.match(startRE);
  if(match){if(active){active.bodyEnd=line.start;result.messages.push(active);result.diagnostics.push(`unclosed ${active.role}`);}const role=match[1].trim()||'unnamed',ordinal=roles.get(role)||0;roles.set(role,ordinal+1);active={id:old.get(`${role}|${ordinal}`)||`m:${role}:${ordinal}`,role,ordinal,openStart:line.start,openEnd:line.next,bodyStart:line.next,bodyEnd:text.length,closed:false};continue;}
  if(endRE.test(line.text)){if(!active){result.diagnostics.push(`stray message end at ${line.start}`);continue;}active.bodyEnd=line.start;active.closeStart=line.start;active.closeEnd=line.next;active.closed=true;result.messages.push(active);active=null;}
 }
 if(active){result.messages.push(active);result.diagnostics.push(`unclosed ${active.role}`);}
 for(const message of result.messages){let fence=null,index=0;for(const line of lines){if(line.start<message.bodyStart||line.start>=message.bodyEnd)continue;const m=line.text.match(/^\s*(`{3,}|~{3,})(.*)$/);if(!m)continue;if(!fence){fence={mark:m[1][0],length:m[1].length,openStart:line.start,openEnd:line.next,bodyStart:line.next,title:m[2].trim()||'plain text',index:index++};continue;}if(m[1][0]===fence.mark&&m[1].length>=fence.length){let bodyEnd=line.start;if(bodyEnd>fence.bodyStart&&text[bodyEnd-1]==='\n')bodyEnd--;result.blocks.push({...fence,id:`${message.id}:b:${fence.index}`,messageId:message.id,messageRole:message.role,bodyEnd,closeStart:line.start,closeEnd:line.next,closed:true});fence=null;}}
  if(fence){result.blocks.push({...fence,id:`${message.id}:b:${fence.index}`,messageId:message.id,messageRole:message.role,bodyEnd:message.bodyEnd,closed:false});result.diagnostics.push(`unclosed code fence in ${message.role}`);}
 }
 return result;
}
window.ChatMLSyntax={START,END,parse:parseChatML};
})();
