// Reuse the reviewed synthetic source/issuer fixture. Only vary Telegram reply
// bodies after its original handler has checked the actual ACK/Receipt boundary.
//
// Injected updates follow Telegram's at-least-once rule: an update stays pending and
// is returned again until a later getUpdates carries an offset above its update_id.
// The connector legitimately abandons an in-flight long poll when an ACK must be sent,
// so a reply written into an abandoned request is not a delivery.
import https from 'node:https';
import { readFileSync, renameSync, writeFileSync } from 'node:fs';
const home = process.argv[3];
const original = https.createServer;
const pending = [];
const confirmed = [];
const queued = new Set();
let requests = 0;
const edit = {update_id:11,edited_message:{message_id:7,from:{id:4},chat:{id:5},text:'synthetic edited ingress'}};
const ignored = {update_id:12,poll:{id:'ignored-synthetic'}};
// A platform-side duplicate of an already confirmed update: its offset is already
// below the cursor, so it is confirmed only by a poll after a live reply carried it.
const replay = {update_id:10,message:{message_id:7,from:{id:4},chat:{id:5},text:'synthetic ingress text'}};
function queue(name, update) {
  if (!queued.has(name)) { queued.add(name); pending.push({ name, update, servedAt: null }); }
}
https.createServer = function(options, handler) {
  return original.call(this, options, (req, res) => {
    if (new URL(req.url, 'https://fixture.invalid').pathname.endsWith('/getUpdates')) {
      const seq = ++requests;
      const end = res.end;
      res.end = function(bytes, ...rest) {
        let settings;
        try { settings = JSON.parse(readFileSync(home + '/ingress-settings.json')); } catch { settings = {}; }
        const offset = req.telegramOffset ?? 0;
        for (let i = pending.length - 1; i >= 0; i--) {
          const item = pending[i];
          if (item.servedAt !== null && seq > item.servedAt && offset > item.update.update_id) {
            confirmed.push(item.name);
            pending.splice(i, 1);
          }
        }
        if (settings.replay) queue('replay', replay);
        if (settings.edit) queue('edit', edit);
        if (settings.ignored && confirmed.includes('edit')) queue('ignored', ignored);
        const value = JSON.parse(bytes);
        const live = !(res.destroyed || res.socket?.destroyed);
        if (!value.result.length && pending.length) {
          value.result = pending.map(item => item.update);
          if (live) for (const item of pending) item.servedAt ??= seq;
        }
        writeFileSync(home + '/ingress-telegram.json.tmp', JSON.stringify({ confirmed }));
        renameSync(home + '/ingress-telegram.json.tmp', home + '/ingress-telegram.json');
        return end.call(this, JSON.stringify(value), ...rest);
      };
    }
    return handler(req, res);
  });
};
await import('../ingress_runtime/fixture.mjs');
