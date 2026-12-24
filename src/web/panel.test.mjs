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

// The version card, with a status of the test's own.
function versionCard() {
  const from = script.indexOf('const UPD = {'), to = script.indexOf('async function startUpdate(');
  assert.ok(0 < from && from < to);
  const made = {};
  const $ = id => made[id] ||= { hidden: false, disabled: false, bad: false, classList: { toggle(_, on) { made[id].bad = on; } }, replaceChildren(text) { this.textContent = text; } };
  const S = { status: { version: '1.0.0', update: null, updating: { state: 'idle' }, looked: null } };
  const env = { $, S, api: null, t: (key, args) => [key, ...Object.values(args || {})].join(' '), h: () => '', store: { get: () => null },
    fmtDate: at => `at ${at}`, toast: text => { env.toasted = text; }, loadLog() {}, waitForUpdate() {} };
  vm.runInNewContext(`${script.slice(from, to)}; renderUpdate()`, env);
  const card = () => ({ says: $('#updSub').textContent, bad: $('#updSub').bad, look: !$('#updLook').hidden && !$('#updLook').disabled, go: !$('#updCardGo').hidden });
  return { env, S, card, render: () => { env.renderUpdate(); return card(); } };
}

test('the version card says what is known, and Check looks again', async () => {
  const { env, S, card, render } = versionCard();
  assert.deepEqual(card(), { says: 'upd.card_none', bad: false, look: true, go: false });
  S.status.looked = { at: 5, failed: null };
  assert.equal(render().says, 'upd.looked at 5');
  // While it looks, the button waits
  let answer;
  env.api = () => new Promise(done => { answer = done; });
  let pressed = env.$('#updLook').onclick();
  assert.deepEqual(card(), { says: 'upd.looking', bad: false, look: false, go: false });
  answer({ update: null, updating: { state: 'idle' }, looked: { at: 9, failed: null } });
  await pressed;
  assert.deepEqual(card(), { says: 'upd.newest at 9', bad: false, look: true, go: false });
  // A later look by itself says only when it was
  S.status.looked = { at: 12, failed: null };
  assert.equal(render().says, 'upd.looked at 12');
  S.status.looked = { at: 13, failed: 'no network' };
  assert.deepEqual(render(), { says: 'upd.look_failed no network', bad: true, look: true, go: false });
  // One that was found is offered, whatever a later look came to
  S.status.update = { version: '2.0.0', notes: '' };
  const offered = render();
  assert.equal(offered.says.trim().startsWith('upd.card_new 2.0.0'), true);
  assert.deepEqual([offered.bad, offered.look, offered.go], [false, false, true]);
});

test('Check can be pressed again when StrCu did not answer', async () => {
  const { env, card } = versionCard();
  env.api = async () => { throw new Error('gone'); };
  await env.$('#updLook').onclick();
  assert.equal(env.toasted, 'gone');
  assert.equal(card().look, true);
});

test('where WebSocket never works, pictures are fetched instead', () => {
  const view = liveView({ away: () => true });
  view.until(60_000);
  assert.equal(view.LV.open, false);
  assert.equal(view.LV.poll, true);
});
