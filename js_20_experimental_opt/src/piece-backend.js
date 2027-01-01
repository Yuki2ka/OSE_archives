/* Direct text-store backend. Syntax deliberately does not live here. */
class PieceNode { constructor(source,chunk,start,length){this.source=source;this.chunk=chunk;this.start=start;this.length=length;this.size=length;this.priority=Math.random();this.left=null;this.right=null;} }
class PieceTable {
 constructor(text=''){this.reset(text);}
 reset(text){this.original=text;this.additions=[];this.root=text.length?new PieceNode(0,0,0,text.length):null;this.dirty=true;}
 size(n){return n?n.size:0;}
 update(n){if(n)n.size=n.length+this.size(n.left)+this.size(n.right);return n;}
 merge(a,b){if(!a)return b;if(!b)return a;if(a.priority<b.priority){a.right=this.merge(a.right,b);return this.update(a);}b.left=this.merge(a,b.left);return this.update(b);}
 split(n,index){if(!n)return[null,null];const left=this.size(n.left),end=left+n.length;if(index<left){const[a,b]=this.split(n.left,index);n.left=b;return[a,this.update(n)];}if(index>end){const[a,b]=this.split(n.right,index-end);n.right=a;return[this.update(n),b];}if(index===left){const a=n.left;n.left=null;return[a,this.update(n)];}if(index===end){const b=n.right;n.right=null;return[this.update(n),b];}const cut=index-left,a=new PieceNode(n.source,n.chunk,n.start,cut),b=new PieceNode(n.source,n.chunk,n.start+cut,n.length-cut);return[this.merge(n.left,a),this.merge(b,n.right)];}
 get length(){return this.size(this.root);}
 replace(start,end,text){const s=Math.max(0,Math.min(start,this.length)),e=Math.max(s,Math.min(end,this.length));const[a,after]=this.split(this.root,e),[before]=this.split(a,s);let insert=null;if(text.length){const chunk=this.additions.push(text)-1;insert=new PieceNode(1,chunk,0,text.length);}this.root=this.merge(this.merge(before,insert),after);this.dirty=true;}
 toString(){if(!this.dirty&&this.cache!==undefined)return this.cache;const out=[],stack=[];let n=this.root;while(stack.length||n){while(n){stack.push(n);n=n.left;}n=stack.pop();const src=n.source===0?this.original:this.additions[n.chunk];out.push(src.slice(n.start,n.start+n.length));n=n.right;}this.cache=out.join('');this.dirty=false;return this.cache;}
}
class PieceTextBackend {
 constructor(){this.name='PieceTable (direct)';this.model=new PieceTable('');this.stats={applied:0,ops:0};}
 reset(text){this.model.reset(text);this.stats={applied:0,ops:0};}
 flush(){}
 text(){return this.model.toString();}
 applyEdit(edit){this.model.replace(edit.start,edit.end,edit.inserted);this.stats.applied++;this.stats.ops++;return edit;}
}
window.PieceTextBackend=PieceTextBackend;
