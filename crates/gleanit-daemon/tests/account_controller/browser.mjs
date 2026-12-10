// The only opener on the fixture PATH. Never opens a desktop browser.
import http from 'node:http';
import https from 'node:https';
import { readFileSync, writeFileSync } from 'node:fs';
const [start] = process.argv.slice(2);
const home = process.env.ACCOUNT_FIXTURE;
process.on('uncaughtException', error => { writeFileSync(home + '/browser-error.txt', String(error.code ?? error.message)); process.exit(1); });
const url = new URL(start);
if (url.protocol !== 'http:' || url.hostname !== '127.0.0.1' || url.pathname !== '/start' || url.search || url.hash) process.exit(91);
writeFileSync(home + '/opener.json', JSON.stringify(process.argv.slice(2)));
let next = start;
for (let i = 0; i < 4; i++) {
  if (process.env.ACCOUNT_LOGIN_SUB && next.includes('/authorize')) {
    const hinted = new URL(next);
    hinted.searchParams.set('login_hint', process.env.ACCOUNT_LOGIN_SUB);
    next = hinted.href;
  }
  const result = await new Promise((resolve, reject) => {
    const request = (next.startsWith('https:') ? https : http).get(next, { ca: readFileSync(home + '/ca.pem') }, res => { res.resume(); res.on('end', () => resolve({ status: res.statusCode, location: res.headers.location })); });
    request.on('error', reject);
  });
  writeFileSync(home + '/browser-hop.json', JSON.stringify({ hop: i, status: result.status }));
  if (result.status === 302) {
    let settings = {}; try { settings = JSON.parse(readFileSync(home + '/settings.json')); } catch {}
    if (settings.holdBrowser) { writeFileSync(home + '/browser-location', result.location); writeFileSync(home + '/browser-held', 'held'); break; }
    next = result.location; continue;
  }
  writeFileSync(home + '/browser-result.json', JSON.stringify({ status: result.status }));
  break;
}
