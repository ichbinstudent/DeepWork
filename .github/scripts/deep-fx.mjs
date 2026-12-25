// deep-fx.mjs SECONDS URL...: load the pages in turn in the running Firefox and print what changes.
const ws=new WebSocket('ws://127.0.0.1:9333/session'); let n=0; const w=new Map();
await new Promise((r,j)=>{ws.onopen=r;ws.onerror=j});
ws.onmessage=m=>{const d=JSON.parse(m.data); w.get(d.id)?.(d)};
const c=(method,params={})=>new Promise(r=>{w.set(++n,r);ws.send(JSON.stringify({id:n,method,params}))});
await c('session.new',{capabilities:{}});
const t=(await c('browsingContext.getTree')).result.contexts[0].context; const last={}; const end=Date.now()+1000*process.argv[2];
do { for (const u of process.argv.slice(3)) {
 const s=Date.now(); const r=await Promise.race([c('browsingContext.navigate',{context:t,url:u+'?'+Date.now(),wait:'complete'}),new Promise(r=>setTimeout(()=>r({error:'slow'}),9000))]);
 const o=r.error?`${r.error} ${r.message??''}`:(await c('script.evaluate',{expression:"document.title.slice(0,20)+' '+performance.getEntriesByType('navigation')[0].nextHopProtocol",target:{context:t},awaitPromise:false})).result?.result?.value;
 if (last[u]!==o) console.log(`  ${new Date().toISOString().slice(11,21)} ${u} -> ${o} (${Date.now()-s} ms)`); last[u]=o; await new Promise(r=>setTimeout(r,1500)); } } while (Date.now()<end);
await c('session.end'); process.exit(0);
