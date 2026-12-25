// Temporary: run .github/vm/NAME.sh each time it changes on the branch, and
// hand back what came out as an artifact.
const fs = require('fs'), cp = require('child_process');
const sleep = (s) => new Promise((r) => setTimeout(r, s * 1000));
(async () => {
  const name = process.env.INPUT_NAME, branch = process.env.GITHUB_REF_NAME;
  const url = `${process.env.GITHUB_API_URL}/repos/${process.env.GITHUB_REPOSITORY}/contents/.github/vm/${name}.sh?ref=${encodeURIComponent(branch)}`;
  const headers = { authorization: `Bearer ${process.env.INPUT_TOKEN}`, accept: 'application/vnd.github+json', 'cache-control': 'no-cache' };
  const { DefaultArtifactClient } = await import('/vm/node_modules/@actions/artifact/lib/artifact.js');
  const artifacts = new DefaultArtifactClient();
  let last = '', idle = Date.now();
  while (Date.now() - idle < 75 * 60e3) {
    let file;
    try {
      const r = await fetch(url, { headers });
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      file = await r.json();
    } catch (e) { console.log(String(e)); await sleep(15); continue; }
    if (file.sha === last) { await sleep(6); continue; }
    last = file.sha;
    const script = Buffer.from(file.content, 'base64').toString();
    fs.writeFileSync('/vm/cmd.sh', script);
    cp.execSync('mkdir -p /vm/out && sudo rm -rf /vm/out/*');
    console.log(`==== ${file.sha.slice(0, 7)}`);
    const r = cp.spawnSync('timeout', ['2400', 'bash', '-c', 'bash /vm/cmd.sh > /vm/out/out.txt 2>&1 < /dev/null'], { cwd: '/vm', stdio: 'inherit' });
    fs.appendFileSync('/vm/out/out.txt', `\n--- exit ${r.status}\n`);
    console.log(fs.readFileSync('/vm/out/out.txt', 'utf8'));
    cp.execSync('sudo chmod -R a+rX /vm/out');
    const files = fs.readdirSync('/vm/out').map((f) => `/vm/out/${f}`);
    await artifacts.uploadArtifact(`${name}-${file.sha.slice(0, 7)}`, files, '/vm/out', { retentionDays: 2 });
    idle = Date.now();
    if (script.includes('# last')) return;
  }
})().catch((e) => { console.log(e); process.exit(1); });
