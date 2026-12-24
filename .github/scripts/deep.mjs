// deep.mjs PORT URL SHOT: open URL in a tab of a running Chromium and say what it shows.
import { writeFileSync } from 'node:fs';
const [port, url, shot] = process.argv.slice(2);
const base = `http://127.0.0.1:${port}`;
const tab = await (await fetch(`${base}/json/new?${encodeURIComponent('about:blank')}`, { method: 'PUT' })).json();
const ws = new WebSocket(tab.webSocketDebuggerUrl);
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
let n = 0; const wait = new Map();
ws.onmessage = (m) => { const d = JSON.parse(m.data); wait.get(d.id)?.(d.result ?? d.error); };
const call = (method, params = {}) => new Promise((r) => { wait.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
const nav = await call('Page.navigate', { url });
await new Promise((r) => setTimeout(r, 4000));
const text = await call('Runtime.evaluate', { expression: 'document.title + " | " + document.body?.innerText.slice(0, 220)' });
console.log(`${url} -> ${nav.errorText ?? 'loaded'} :: ${String(text.result?.value).replace(/\s+/g, ' ')}`);
if (shot) { const s = await call('Page.captureScreenshot'); writeFileSync(shot, Buffer.from(s.data, 'base64')); }
process.exit(0);
