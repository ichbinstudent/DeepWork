const ws=new WebSocket('ws://127.0.0.1:9333/session'); let n=0; const w=new Map();
await new Promise((r,j)=>{ws.onopen=r;ws.onerror=j});
ws.onmessage=m=>{const d=JSON.parse(m.data); w.get(d.id)?.(d)};
const c=(method,params={})=>new Promise(r=>{w.set(++n,r);ws.send(JSON.stringify({id:n,method,params}))});
const v=await c('session.new',{capabilities:{}}); console.log('  browser', v.result?.capabilities?.browserVersion);
const t=(await c('browsingContext.getTree')).result.contexts[0].context;
for (const u of process.argv.slice(2)) { for (let k=0;k<2;k++) {
 const s=Date.now(); const r=await Promise.race([c('browsingContext.navigate',{context:t,url:u+'?'+Date.now(),wait:'complete'}),new Promise(r=>setTimeout(()=>r({error:'slow'}),15000))]);
 const o=r.error?`${r.error} ${r.message??''}`:(await c('script.evaluate',{expression:"document.title+' '+performance.getEntriesByType('navigation')[0].nextHopProtocol",target:{context:t},awaitPromise:false})).result?.result?.value;
 console.log(`  ${u} -> ${o} (${Date.now()-s} ms)`); } }
await c('session.end'); process.exit(0);
