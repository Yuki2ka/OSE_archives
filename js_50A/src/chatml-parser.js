/* Shared, backend-independent ChatML + Markdown-fence parser. */
(() => {
'use strict';
const LT=String.fromCharCode(60), BAR=String.fromCharCode(124);
const START=LT+BAR+'im_start'+BAR+'>', END=LT+BAR+'im_end'+BAR+'>';
function linesOf(text){const out=[];let start=0;while(start<=text.length){const nl=text.indexOf('\n',start),end=nl<0?text.length:nl;out.push({start,end,next:nl<0?text.length:nl+1,text:text.slice(start,end)});if(nl<0)break;start=nl+1;}return out;}
function fenceMatch(line){return line.match(/^\s*(`{3,}|~{3,})(.*)$/);}
function isBareFence(line){const m=fenceMatch(line);return !!m&&m[2].trim()==='';}
function previousBlockName(lines,lineIndex,message){
 const prev=lines[lineIndex-1];
 if(!prev||prev.start<message.bodyStart)return {name:'Unnamed block',unnamed:true};
 const candidate=prev.text.trim();
 if(!candidate||isBareFence(candidate))return {name:'Unnamed block',unnamed:true};
 return {name:candidate,unnamed:false};
}
function parseChatML(text, previous={messages:[]}){
 const result={messages:[],blocks:[],images:[],audio:[],diagnostics:[]}, old=new Map();
 for(const m of previous.messages||[])old.set(`${m.role}|${m.ordinal}`,m.id);
 const lines=linesOf(text), roles=new Map();let active=null;
 for(const line of lines){
  if(line.text.startsWith(START)){
   if(active){active.bodyEnd=line.start;result.messages.push(active);result.diagnostics.push(`unclosed ${active.role}`);}
   const role=line.text.slice(START.length).trim()||'unnamed',ordinal=roles.get(role)||0;roles.set(role,ordinal+1);
   active={id:old.get(`${role}|${ordinal}`)||`m:${role}:${ordinal}`,role,ordinal,openStart:line.start,openEnd:line.next,bodyStart:line.next,bodyEnd:text.length,closed:false};
   continue;
  }
  if(line.text.startsWith(END)&&line.text.slice(END.length).trim()===''){
   if(!active){result.diagnostics.push(`stray message end at ${line.start}`);continue;}
   active.bodyEnd=line.start;active.closeStart=line.start;active.closeEnd=line.next;active.closed=true;result.messages.push(active);active=null;
  }
 }
 if(active){result.messages.push(active);result.diagnostics.push(`unclosed ${active.role}`);}
 for(const message of result.messages){let fence=null,index=0;for(let lineIndex=0;lineIndex<lines.length;lineIndex++){const line=lines[lineIndex];if(line.start<message.bodyStart||line.start>=message.bodyEnd)continue;const m=fenceMatch(line.text);if(!m)continue;if(!fence){const named=previousBlockName(lines,lineIndex,message);fence={mark:m[1][0],length:m[1].length,openStart:line.start,openEnd:line.next,bodyStart:line.next,title:m[2].trim()||'plain text',name:named.name,unnamed:named.unnamed,index:index++};continue;}if(m[1][0]===fence.mark&&m[1].length>=fence.length){let bodyEnd=line.start;if(bodyEnd>fence.bodyStart&&text[bodyEnd-1]==='\n')bodyEnd--;result.blocks.push({...fence,id:`${message.id}:b:${fence.index}`,messageId:message.id,messageRole:message.role,bodyEnd,closeStart:line.start,closeEnd:line.next,closed:true});fence=null;}}
  if(fence){result.blocks.push({...fence,id:`${message.id}:b:${fence.index}`,messageId:message.id,messageRole:message.role,bodyEnd:message.bodyEnd,closed:false});result.diagnostics.push(`unclosed code fence in ${message.role}`);}
 }
 if(window.MediaReferenceParser){result.images=window.MediaReferenceParser.findImages(text,result.messages);result.audio=window.MediaReferenceParser.findAudio(text,result.messages);}
 return result;
}
window.ChatMLSyntax={START,END,parse:parseChatML};
})();
