// Where the wake script may send a key: the address `stonewave agent connect` recorded, and no other. Every folder is the test's own.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setupFrom } from '../../assets/fleet-watch.mjs';

const script = fileURLToPath(new URL('../../assets/fleet-watch.mjs', import.meta.url));
const ID = '0a1b2c3d-0000-4000-8000-000000000001';
const KEY = `wak_${ID}_storedTestKey`;
const A = 'https://wave.example';
const B = 'https://wave-two.example';

/** A made-up computer: the program's own folder, the folder the script lies in, and one somewhere else. */
function computer(t) {
  const root = mkdtempSync(join(tmpdir(), 'fleet-address-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const folder = (name) => { const d = join(root, name); mkdirSync(d, { recursive: true }); return d; };
  const base = folder('base');
  const own = folder(join('base', 'wave'));
  const beside = folder('script');
  const away = folder('away');
  const env = { LOCALAPPDATA: base, XDG_CONFIG_HOME: base };
  const record = (dir, wave, name = 'bot') => writeFileSync(join(dir, `${name}.json`), JSON.stringify({ agent_id: ID, urls: { wave } }));
  const keyFile = (dir, name = 'bot.key') => { writeFileSync(join(dir, name), `${KEY}\n`); return join(dir, name); };
  const ask = (wave, more) => setupFrom({ ...env, WAVE_MCP_URL: `${wave}/mcp`, ...more }, beside);
  return { root, own, beside, away, env, record, keyFile, ask };
}

const goes = (answer) => assert.equal(answer.key, KEY, answer.error);
const differs = (answer) => assert.match(answer.error ?? '', /another address .* nothing is sent/);
const unrecorded = (answer) => assert.match(answer.error ?? '', /no Wave address is recorded/);

test('the record in the program folder counts wherever the script and the key file lie', (t) => {
  const c = computer(t);
  c.record(c.own, A);
  c.keyFile(c.own);
  const copy = c.keyFile(c.away, 'copy');
  for (const more of [{ WAVE_AGENT_KEY: KEY }, { WAVE_AGENT_KEY_FILE: join(c.own, 'bot.key') }, { WAVE_AGENT_KEY_FILE: copy }]) {
    goes(c.ask(A, more));
    differs(c.ask(B, more));
  }
});

test('a key in the program folder without a record goes nowhere', (t) => {
  const c = computer(t);
  const file = c.keyFile(c.own);
  unrecorded(c.ask(A, { WAVE_AGENT_KEY: KEY }));
  unrecorded(c.ask(A, { WAVE_AGENT_KEY_FILE: file }));
  writeFileSync(join(c.own, 'bot.json'), JSON.stringify({ agent_id: ID }));
  unrecorded(c.ask(A, { WAVE_AGENT_KEY: KEY }));
});

test('another spelling of the folder is the same folder', (t) => {
  const c = computer(t);
  c.keyFile(c.own);
  let other;
  if (process.platform === 'win32') other = c.own.toUpperCase();
  else { other = join(c.root, 'link'); symlinkSync(c.own, other); }
  unrecorded(c.ask(A, { WAVE_AGENT_KEY_FILE: join(other, 'bot.key') }));
});

test('a record beside the key file is the only one that counts', (t) => {
  const c = computer(t);
  c.record(c.own, A, 'older');
  c.record(c.beside, A, 'older');
  const file = c.keyFile(c.away);
  c.record(c.away, B);
  goes(c.ask(B, { WAVE_AGENT_KEY_FILE: file }));
  differs(c.ask(A, { WAVE_AGENT_KEY_FILE: file }));
});

test('for a key from a variable the program folder comes before the script folder', (t) => {
  const c = computer(t);
  c.record(c.beside, A);
  differs(c.ask(B, { WAVE_AGENT_KEY: KEY }));
  c.record(c.own, B);
  goes(c.ask(B, { WAVE_AGENT_KEY: KEY }));
  differs(c.ask(A, { WAVE_AGENT_KEY: KEY }));
});

test('an address is the same however it is written; a key never connected here has no record', (t) => {
  const c = computer(t);
  goes(c.ask(B, { WAVE_AGENT_KEY: KEY }));
  c.record(c.own, A);
  for (const written of ['https://WAVE.example', 'https://wave.example.', 'https://wave.example:443', 'https://wave.example:0443', 'https://wave.example.:']) {
    goes(c.ask(written, { WAVE_AGENT_KEY: KEY }));
  }
  differs(c.ask('https://wave.example:444', { WAVE_AGENT_KEY: KEY }));
});

test('run from elsewhere, the script hands another address nothing', async (t) => {
  const c = computer(t);
  c.record(c.own, A);
  c.keyFile(c.own);
  let asked = 0;
  const server = createServer((req, res) => { asked += 1; res.end('{}'); });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  t.after(() => new Promise((done) => { server.close(done); server.closeAllConnections(); }));
  const env = { ...c.env, WAVE_MCP_URL: `http://127.0.0.1:${server.address().port}/mcp`, WAVE_AGENT_KEY: KEY };
  const out = await new Promise((done) => execFile(process.execPath, [script, '--once', '--state', join(c.away, 'state.json')],
    { env, cwd: c.away, timeout: 10_000 }, (err, stdout) => done({ code: err?.code ?? 0, stdout })));
  assert.equal(out.code, 2, out.stdout);
  assert.match(out.stdout, /nothing is sent/);
  assert.equal(asked, 0);
});
