// Reuse the reviewed synthetic source/issuer fixture. Only vary Telegram reply
// bodies after its original handler has checked the actual ACK/Receipt boundary.
import https from 'node:https';
import { readFileSync } from 'node:fs';
const home = process.argv[3];
const original = https.createServer;
let editSent = false, ignoredSent = false, replaySent = false;
https.createServer = function(options, handler) {
  return original.call(this, options, (req, res) => {
    if (new URL(req.url, 'https://fixture.invalid').pathname.endsWith('/getUpdates')) {
      const end = res.end;
      res.end = function(bytes, ...rest) {
        let settings;
        try { settings = JSON.parse(readFileSync(home + '/ingress-settings.json')); } catch { settings = {}; }
        const value = JSON.parse(bytes);
        if (!value.result.length) {
          if (settings.edit && !editSent) {
            editSent = true;
            value.result = [{update_id:11,edited_message:{message_id:7,from:{id:4},chat:{id:5},text:'synthetic edited ingress'}}];
          } else if (settings.ignored && !ignoredSent) {
            ignoredSent = true;
            value.result = [{update_id:12,poll:{id:'ignored-synthetic'}}];
          } else if (settings.replay && !replaySent) {
            replaySent = true;
            value.result = [{update_id:10,message:{message_id:7,from:{id:4},chat:{id:5},text:'synthetic ingress text'}}];
          }
        }
        return end.call(this, JSON.stringify(value), ...rest);
      };
    }
    return handler(req, res);
  });
};
await import('../ingress_runtime/fixture.mjs');
