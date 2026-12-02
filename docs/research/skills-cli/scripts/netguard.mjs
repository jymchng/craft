// Preloaded with NODE_OPTIONS=--import. Logs and BLOCKS every outbound network attempt.
import net from 'node:net';
import fs from 'node:fs';
const LOG = process.env.NETGUARD_LOG;
const note = (what) => { try { fs.appendFileSync(LOG, `${process.pid} ${what}\n`); } catch {} };
const origConnect = net.Socket.prototype.connect;
net.Socket.prototype.connect = function (...args) {
  const a = args[0];
  const target = typeof a === 'object' && a ? `${a.host ?? ''}:${a.port ?? ''}${a.path ? ' path=' + a.path : ''}` : String(a);
  note(`BLOCKED net.connect ${target}`);
  const err = new Error('netguard: outbound network blocked');
  err.code = 'ECONNREFUSED';
  process.nextTick(() => this.destroy(err));
  return this;
};
const origFetch = globalThis.fetch;
globalThis.fetch = async (url, ...rest) => {
  note(`BLOCKED fetch ${String(url instanceof Request ? url.url : url).replace(/\?.*/, '?<query elided>')}`);
  throw new TypeError('netguard: fetch blocked');
};
import dns from 'node:dns';
const origLookup = dns.lookup;
dns.lookup = (host, ...rest) => { note(`BLOCKED dns.lookup ${host}`); const cb = rest.at(-1); process.nextTick(() => cb(Object.assign(new Error('netguard'), { code: 'ENOTFOUND' }))); };
note('netguard active');
