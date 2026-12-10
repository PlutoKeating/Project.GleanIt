// Reuse the controller's actual issuer + production Node adapter, adding only
// source protocol peers and transport fault observation. No metadata substitute.
import https from 'node:https';
import { readFileSync, renameSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { DatabaseSync } from 'node:sqlite';
const [service, home] = process.argv.slice(2);
const require = createRequire(service + '/package.json');
const { WebSocketServer } = require('ws'); // existing locked dev transitive dependency
const original = https.createServer;
const observed = { posts: [], reads: [], acks: 0, connections: 0, closes: 0, positiveOffsets: [], failures: [] };
function settings() { try { return JSON.parse(readFileSync(home + '/ingress-settings.json')); } catch { return {}; } }
// The test polls this file; replace it whole so a reader never sees a partial write.
function save() { writeFileSync(home + '/ingress-observed.json.tmp', JSON.stringify(observed)); renameSync(home + '/ingress-observed.json.tmp', home + '/ingress-observed.json'); }
function json(res, value) { res.writeHead(200, { 'Content-Type': 'application/json' }); res.end(JSON.stringify(value)); }
function durable(requireReceipt, target) {
  const cfg = settings();
  const db = new DatabaseSync(cfg.db, { readOnly: true });
  try {
    if (Number(db.prepare("SELECT count(*) AS n FROM inbox_objects WHERE scope='' AND name GLOB 'events/*'").get().n) < 1) throw Error('missing event');
    if (requireReceipt) {
      const rows = db.prepare('SELECT p.data, s.receipt FROM inbox_publications p JOIN inbox_seals s ON s.id=p.id').all();
      const match = rows.find(row => {
        const ack = JSON.parse(Buffer.from(row.data));
        return typeof target === 'number' ? ack.target.offset === target : ack.target.message_id === target;
      });
      if (!match?.receipt) throw Error('missing exact target receipt');
      const ack = JSON.parse(Buffer.from(match.data));
      const receipt = JSON.parse(Buffer.from(match.receipt));
      if (JSON.stringify(ack.publication) !== JSON.stringify(receipt.publication)) throw Error('receipt original mismatch');
    }
  } catch (e) { observed.failures.push(e.message); } finally { db.close(); save(); }
}
const official = Buffer.from(readFileSync(new URL('../../../gleanit-channels/tests/connectors/feishu-official.base64', import.meta.url), 'utf8').trim(), 'base64');
https.createServer = function(options, handler) {
  let firstPoll = true;
  const server = original.call(this, options, async (req, res) => {
    const path = new URL(req.url, 'https://fixture.invalid').pathname;
    const origin = 'https://' + req.headers.host;
    const cfg = settings();
    if (path.startsWith('/bot') || path === '/callback/ws/endpoint' || path === '/v1.0/gateway/connections/open') {
      let body = ''; for await (const chunk of req) body += chunk;
      const value = JSON.parse(body);
      req.telegramOffset = value.offset; // read by wrappers that model update confirmation
      if (path.endsWith('/getMe')) return json(res, { ok: true, result: { id: 42, is_bot: true } });
      if (path.endsWith('/getWebhookInfo')) return json(res, { ok: true, result: { url: '' } });
      if (path.endsWith('/getUpdates')) {
        if (value.offset) { durable(true, value.offset); observed.positiveOffsets.push(value.offset); save(); }
        const events = firstPoll ? [{ update_id: 10, message: { message_id: 7, from: { id: 4 }, chat: { id: 5 }, text: 'synthetic ingress text' } }] : [];
        firstPoll = false;
        if (!events.length) await new Promise(resolve => setTimeout(resolve, 40));
        return json(res, { ok: true, result: events });
      }
      if (path === '/callback/ws/endpoint') {
        if (value.AppID !== 'app-test' || value.AppSecret !== 'synthetic-secret') observed.failures.push('feishu credentials');
        return json(res, { code: 0, data: { URL: origin.replace('https:', 'wss:') + '/fixture/ws/feishu?service_id=9', ClientConfig: { PingInterval: 120 } } });
      }
      if (value.clientId !== 'client-test' || value.clientSecret !== 'synthetic-secret') observed.failures.push('dingtalk credentials');
      return json(res, { endpoint: origin.replace('https:', 'wss:') + '/fixture/ws/dingtalk', ticket: 'synthetic-ticket' });
    }
    if (path.includes('/ingress/')) {
      if (req.method === 'POST') {
        if (cfg.dropBeforeIngress) {
          let body = ''; for await (const chunk of req) body += chunk;
          observed.posts.push(body); durable(false); res.destroy(); return;
        }
        let body = ''; req.on('data', chunk => { body += chunk; });
        req.on('end', () => { observed.posts.push(body); durable(false); });
        // Suppress every body chunk, not only end(): a Content-Length response
        // may already be complete at the client before ServerResponse.end().
        if (cfg.holdIngress || (cfg.dropIngress && !observed.dropped)) res.write = () => true;
        const end = res.end;
        res.end = function(...args) {
          if (cfg.holdIngress) { observed.held = true; save(); return this; }
          if (cfg.dropIngress && !observed.dropped) { observed.dropped = true; save(); this.destroy(); return this; }
          return end.apply(this, args);
        };
      } else if (req.url.includes('run_id=')) { observed.reads.push(req.url); save(); }
    }
    return handler(req, res);
  });
  const ws = new WebSocketServer({ noServer: true });
  const sockets = new Set();
  server.on('connection', socket => { sockets.add(socket); socket.on('close', () => sockets.delete(socket)); });
  process.stdin.once('end', () => { for (const connection of ws.clients) connection.terminate(); for (const socket of sockets) socket.destroy(); });
  server.on('upgrade', (req, socket, head) => {
    if (!req.url.startsWith('/fixture/ws/')) return socket.destroy();
    ws.handleUpgrade(req, socket, head, connection => {
      const feishu = req.url.includes('/feishu');
      observed.connections++; save();
      let sequence = 0;
      const send = () => {
        sequence++;
        if (feishu) return connection.send(official);
        connection.send(JSON.stringify({ specVersion: '1.0', type: 'CALLBACK',
          headers: { messageId: 'transport-' + sequence, topic: '/v1.0/im/bot/messages/get' },
          data: JSON.stringify({ msgId: 'stable-message', msgtype: 'text', text: { content: 'synthetic ingress text' }, senderId: 'synthetic-sender' }) }));
      };
      connection.on('message', (data, binary) => {
        // Official protobuf ping starts with zero SeqID; fixture event ACK keeps 17.
        if (feishu && (!binary || data[1] !== 17)) return;
        if (!feishu && JSON.parse(data).headers.messageId.startsWith('ping')) return;
        durable(true, feishu ? 'official-transport' : JSON.parse(data).headers.messageId); observed.acks++; save();
        if (!feishu && sequence === 1 && settings().duplicate) send();
      });
      let sentPending = false;
      const timer = setInterval(() => { if (!sentPending && settings().sendPending) { sentPending = true; send(); } }, 10);
      connection.on('close', () => { clearInterval(timer); observed.closes++; save(); });
      send();
    });
  });
  return server;
};
await import('../account_controller/fixture.mjs');
