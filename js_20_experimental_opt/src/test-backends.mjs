import fs from 'node:fs';
import vm from 'node:vm';
const root=new URL('.',import.meta.url), read=(n)=>fs.readFileSync(new URL(n,root),'utf8');
const box={console,Math,requestAnimationFrame:(fn)=>fn(),window:null};box.window=box;vm.createContext(box);
for(const f of ['piece-backend.js','slot-backend.js','chatml-parser.js'])vm.runInContext(read(f),box,{filename:f});
const start=box.ChatMLSyntax.START,end=box.ChatMLSyntax.END;
const doc=`${start}system\nA\n\`\`\`js\nx\n\`\`\`\n${end}\n${start}user\nB\n${end}\n`;
for(const B of [box.PieceTextBackend,box.SlotBackend]){const b=new B();b.reset(doc);let t=b.text(),tree=box.ChatMLSyntax.parse(t);if(tree.messages.length!==2||tree.blocks.length!==1)throw new Error(`${b.name}: parse mismatch`);const block=tree.blocks[0];b.applyEdit({start:block.bodyEnd,end:block.bodyEnd,inserted:'y'});t=b.text();tree=box.ChatMLSyntax.parse(t,tree);if(!t.includes('xy')||tree.blocks.length!==1)throw new Error(`${b.name}: projected edit mismatch`);console.log(`ok ${b.name}`);}
