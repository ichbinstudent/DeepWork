// deep-probe.mjs SECONDS URL PORT...: open URL again and again in running Chromiums and say when the outcome changes.
const [secs, url, ...ports] = process.argv.slice(2);
const start = Date.now();
await Promise.all(ports.map(async (port) => {
  const tab = await (await fetch(`http://127.0.0.1:${port}/json/new?${encodeURIComponent('about:blank')}`, { method: 'PUT' })).json();
  const ws = new WebSocket(tab.webSocketDebuggerUrl);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  let n = 0; const wait = new Map();
  let how = '';
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    if (d.method === 'Network.responseReceived' && d.params.type === 'Document') { const r = d.params.response; how = `${r.protocol} ${r.remoteIPAddress}${r.connectionReused ? ' reused' : ''}`; }
    wait.get(d.id)?.(d.result ?? d.error);
  };
  const call = (method, params = {}) => new Promise((r) => { wait.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
  await call('Network.enable'); await call('Network.setCacheDisabled', { cacheDisabled: true });
  let last = '';
  while (Date.now() - start < secs * 1000) {
    const nav = await Promise.race([call('Page.navigate', { url: `${url}?${Date.now()}` }), new Promise((r) => setTimeout(() => r({ errorText: 'slow' }), 8000))]);
    await new Promise((r) => setTimeout(r, 100)); const now = nav.errorText ?? `loaded ${how}`;
    if (now !== last) { console.log(`  ${port} ${((Date.now() - start) / 1000).toFixed(1)} s: ${now}`); last = now; }
    await new Promise((r) => setTimeout(r, 700));
  }
  await fetch(`http://127.0.0.1:${port}/json/close/${tab.id}`);
}));
process.exit(0);
