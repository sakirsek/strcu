// The panel's script, looked at without a browser: node --test src/web/panel.test.mjs (Node 20 or later, no packages).

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import vm from 'node:vm';

const page = readFileSync(new URL('./index.html', import.meta.url), 'utf8').replaceAll('\r\n', '\n');
const [, markup, script] = page.match(/^([\s\S]*)\n<script>\n([\s\S]*)\n<\/script>/);

test('the script can be read', () => {
  new vm.Script(script, { filename: 'panel.js' });
});

test('every element it asks for by id is on the page', () => {
  const made = new Set([...(markup + script).matchAll(/\bid(?:="|: ')([\w-]+)["']/g)].map(m => m[1]));
  const asked = new Set([...script.matchAll(/\$\('#([\w-]+)'/g)].map(m => m[1]));
  assert.ok(asked.size > 100, `only ${asked.size} found: the search no longer fits the script`);
  // '#mst' + n: the steps of a macro, numbered as they are drawn
  assert.deepEqual([...asked].filter(id => !made.has(id) && id !== 'mst'), []);
});

// The part that keeps the live view's connection, with a clock and a network of the test's own.
function liveView({ away }) {
  const from = script.indexOf('const LV = {'), to = script.indexOf('function streamSend(');
  assert.ok(0 < from && from < to);
  let now = 0, last = 0, due = [];
  const open = new Set();
  const setTimeout = (run, ms) => { due.push({ at: now + ms, run, id: ++last }); return last; };
  const clearTimeout = id => { due = due.filter(d => d.id !== id); };
  class WebSocket {
    constructor() {
      setTimeout(() => {
        if (away(now)) return this.onclose();
        open.add(this);
        this.onopen();
      }, 50);
    }
    close() { open.delete(this); }
  }
  const nothing = () => {}, said = [];
  const LV = vm.runInNewContext(`${script.slice(from, to)}; streamStart(); LV`, {
    WebSocket, setTimeout, clearTimeout, TextDecoder, S: { mode: 'sd' }, $: () => ({ hidden: false }),
    location: { protocol: 'https:', host: 'strcu.example.com' },
    status: nothing, startLive: nothing, streamCfg: () => said.push('cfg'), streamVisible: () => said.push('in view or not'), streamFrame: nothing, renderLiveDot: nothing,
  });
  return {
    LV, said,
    until(ms) {
      for (;;) {
        due.sort((a, b) => a.at - b.at);
        if (!due.length || due[0].at > ms) break;
        const next = due.shift();
        now = next.at;
        next.run();
      }
      now = ms;
    },
    drop() { for (const ws of [...open]) { open.delete(ws); ws.onclose(); } },
  };
}

test('the live view comes back however long the network was away', () => {
  for (const secs of [1, 5, 8, 30, 600]) {
    const back = 1000 + secs * 1000;
    const view = liveView({ away: now => now >= 1000 && now < back });
    view.until(1000);
    assert.equal(view.LV.open, true);
    view.drop();
    view.until(back + 6000);
    assert.equal(view.LV.open, true, `after ${secs} s`);
  }
});

test('a connection says first whether the picture is in view', () => {
  const view = liveView({ away: () => false });
  view.until(1000);
  assert.deepEqual(view.said, ['in view or not', 'cfg']);
});

test('where WebSocket never works, pictures are fetched instead', () => {
  const view = liveView({ away: () => true });
  view.until(60_000);
  assert.equal(view.LV.open, false);
  assert.equal(view.LV.poll, true);
});
