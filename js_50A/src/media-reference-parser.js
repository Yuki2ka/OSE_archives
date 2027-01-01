/* Syntax-only media reference discovery.  Never probes the filesystem/network. */
(() => {
'use strict';
const IMAGE_EXTENSIONS=new Set(['apng','avif','bmp','gif','heic','jpeg','jpg','png','svg','tif','tiff','webp']);
const AUDIO_EXTENSIONS=new Set(['aac','aiff','flac','m4a','mp3','oga','ogg','opus','wav','weba']);
const markdown=/!\[[^\]]*\]\(([^)\s]+)(?:\s+[^)]*)?\)/g;
const remote=/https?:\/\/[^\s<>()]+/ig;
const fileUrl=/file:\/\/[^\s<>()]+/ig;
function trim(source){return source.replace(/[.,;:!?]+$/,'');}
function extension(source){const path=source.split(/[?#]/,1)[0].replace(/\/$/,'');const dot=path.lastIndexOf('.');return dot<0?'':path.slice(dot+1).toLowerCase();}
function supported(source, extensions){return extensions.has(extension(source));}
function find(text,messages,extensions,kind){
 const found=[],used=[];
 const add=(start,end,source,sourceKind)=>{if(!source||used.some(([a,b])=>start<b&&end>a))return;found.push({id:`${kind}:${found.length}`,ordinal:found.length,start,end,source,kind:sourceKind,messageId:(messages||[]).find(m=>start>=m.bodyStart&&end<=m.bodyEnd)?.id||null});used.push([start,end]);};
 for(const match of text.matchAll(markdown)){const source=match[1],start=match.index+match[0].indexOf(source);if(supported(source,extensions))add(start,start+source.length,source,'path');}
 for(const re of [remote,fileUrl]){re.lastIndex=0;for(const match of text.matchAll(re)){const source=trim(match[0]);if(supported(source,extensions))add(match.index,match.index+source.length,source,re===remote?'url':'path');}}
 let offset=0;for(const line of text.split(/(?<=\n)/)){const raw=line.replace(/[\r\n]+$/,'');const value=raw.trim();if(value&&supported(value,extensions)&&!(/\s/.test(value))){const start=offset+raw.indexOf(value);add(start,start+value.length,value,'path');}offset+=line.length;}
 return found.sort((a,b)=>a.start-b.start);
}
window.MediaReferenceParser={findImages:(text,messages)=>find(text,messages,IMAGE_EXTENSIONS,'image'),findAudio:(text,messages)=>find(text,messages,AUDIO_EXTENSIONS,'audio')};
})();
