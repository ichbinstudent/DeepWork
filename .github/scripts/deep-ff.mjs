const ws=new WebSocket('ws://127.0.0.1:9333/session'); let n=0; const w=new Map();
await new Promise((r,j)=>{ws.onopen=r;ws.onerror=j});
ws.onmessage=m=>{const d=JSON.parse(m.data); w.get(d.id)?.(d)};
const c=(method,params={})=>new Promise(r=>{w.set(++n,r);ws.send(JSON.stringify({id:n,method,params}))});
await c('session.new',{capabilities:{}});
const t=(await c('browsingContext.getTree')).result.contexts[0].context;
const secs=+process.argv[2]; const s=Date.now(); let last='';
while(Date.now()-s<secs*1000){
 const r=await Promise.race([c('browsingContext.navigate',{context:t,url:process.argv[3]+'?'+Date.now(),wait:'complete'}),new Promise(r=>setTimeout(()=>r({error:'slow'}),9000))]);
 let o=r.error?`${r.error} ${r.message??''}`:(await c('script.evaluate',{expression:"document.title+' '+performance.getEntriesByType('navigation')[0].nextHopProtocol",target:{context:t},awaitPromise:false})).result?.result?.value;
 if(o!==last){console.log("  firefox "+((Date.now()-s)/1000).toFixed(1)+" s: "+o);last=o}
 await new Promise(r=>setTimeout(r,500));
}
await c('session.end'); process.exit(0);
