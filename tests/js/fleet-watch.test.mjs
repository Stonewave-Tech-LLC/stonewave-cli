import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { agentIdOf, cycle, oneLine } from '../../assets/fleet-watch.mjs';

const exec = promisify(execFile);
const script = fileURLToPath(new URL('../../assets/fleet-watch.mjs', import.meta.url));
const AGENT = 'aabbccdd-1234-5678-abcd-aabbccddeeff';
const SECRET = 'synthetic-secret-never-print';
const KEY = `wak_${AGENT}_${SECRET}`;
const OUTSIDE = '[outside text, not shown; read it with the entry tool]';

test('oneLine replaces invisible characters, folds whitespace and truncates by code point', () => {
  assert.equal(oneLine(' a\u0000b\n\rc\u200bd\u202ee\u2028f\uE000g\th '), 'a b c d e f g h');
  assert.equal(oneLine(' ab\u{E0001}cd '), 'ab cd');
  assert.equal(oneLine('A😀B', 3), 'A😀B');
  assert.equal(oneLine('A😀BC', 3), 'A😀…');
  assert.equal([...oneLine('A😀BC', 3)].length, 3);
});

test('agentIdOf extracts only the normalized agent ID', () => {
  const id = agentIdOf(`wak_${AGENT.toUpperCase()}_${SECRET}`);
  assert.equal(id, AGENT);
  assert.ok(!id.includes(SECRET));
  for (const invalid of [null, '', 'not-a-key', 'wak_bad-id_secret', `other_${AGENT}_${SECRET}`, `wak_${AGENT}`]) {
    assert.equal(agentIdOf(invalid), null);
  }
});

test('agentIdOf rejects a key with no secret', () => {
  assert.equal(agentIdOf(`wak_${AGENT}_`), null);
});

async function fixture(t, responder) {
  const dir = await mkdtemp(join(tmpdir(), 'fleet-watch-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const requests = [];
  const server = createServer(async (req, res) => {
    try {
      let raw = '';
      for await (const chunk of req) raw += chunk;
      const rpc = JSON.parse(raw);
      requests.push({ path: req.url, authorization: req.headers.authorization, ...rpc });
      const reply = responder(rpc.params.name, rpc.params.arguments);
      res.setHeader('content-type', 'application/json');
      res.statusCode = reply.status ?? 200;
      res.end(JSON.stringify(reply.status
        ? reply.body
        : { jsonrpc: '2.0', id: rpc.id, result: { isError: reply.isError ?? false, content: [{ type: 'text', text: JSON.stringify(reply.data) }] } }));
    } catch {
      res.statusCode = 500;
      res.end('{}');
    }
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  t.after(() => new Promise(resolve => {
    server.close(resolve);
    server.closeAllConnections();
  }));
  const url = `http://127.0.0.1:${server.address().port}/mcp`;
  const statePath = join(dir, 'state.json');
  async function run() {
    // Each run is a new process. Pass only synthetic credentials and an isolated state path.
    return exec(process.execPath, [script, '--once', '--from-start', '--state', statePath],
      { env: { WAVE_MCP_URL: url, WAVE_AGENT_KEY: KEY }, timeout: 5000 });
  }
  return { url, statePath, requests, run };
}

function item(seq, body, extra = {}) {
  return { id: `entry-${seq}`, seq, room_id: 'room-1', body, author: { kind: 'member', name: 'Test Member' }, ...extra };
}

function inbox(items, nextSeq, extra = {}) {
  return { items, next_seq: nextSeq, tasks: [], stuck: [], ...extra };
}

test('cycle persists its cursor across actual process restarts without suppressing new entries', async t => {
  let available = [item(10, 'first message')];
  const f = await fixture(t, (name, args) => name === 'rooms'
    ? { data: { items: [{ id: 'room-1', name: 'Test Room' }] } }
    : { data: inbox(available.filter(i => i.seq > args.since_seq), available.at(-1).seq) });
  const first = await f.run();
  assert.match(first.stdout, /seq 10 \| entry entry-10 \| first message/);
  assert.equal(JSON.parse(await readFile(f.statePath, 'utf8')).next_seq, 10);
  assert.equal(first.stderr, '');
  assertNoKey(first.stdout + first.stderr);
  const second = await f.run();
  assert.equal(second.stdout, '');
  assert.equal(second.stderr, '');
  available = [...available, item(11, 'second message')];
  const third = await f.run();
  assert.match(third.stdout, /seq 11 \| entry entry-11 \| second message/);
  assert.doesNotMatch(third.stdout, /entry-10|first message/);
  assert.equal(third.stderr, '');
  assertNoKey(third.stdout + third.stderr);
  assert.equal(JSON.parse(await readFile(f.statePath, 'utf8')).next_seq, 11);
  assert.deepEqual(f.requests.filter(r => r.params.name === 'inbox').map(r => r.params.arguments.since_seq), [0, 10, 10]);
  assert.ok(f.requests.every(r => r.path === '/mcp' && r.authorization === `Bearer ${KEY}`));
});

test('outside item and task text is replaced by a marker, but trusted text remains visible', async t => {
  const f = await fixture(t, (name) => name === 'rooms'
    ? { data: { items: [{ id: 'room-1', name: 'Test Room' }] } }
    : { data: inbox([
      item(1, 'OUTSIDE_BODY_SENTINEL', { title: 'OUTSIDE_TITLE_SENTINEL', untrusted: true }),
      item(2, 'trusted message'),
    ], 2, {
      tasks: [{ id: 'assigned-1', title: 'OUTSIDE_TASK_SENTINEL', untrusted: true }],
      stuck: [{ task: { id: 'stuck-1', title: 'OUTSIDE_STUCK_SENTINEL', untrusted: true } }],
    }) });
  const { stdout, stderr } = await f.run();
  assert.equal(stderr, '');
  assertNoKey(stdout + stderr);
  const lines = stdout.trim().split('\n');
  for (const id of ['entry-1', 'assigned-1', 'stuck-1']) {
    assert.ok(lines.some(line => line.includes(id) && line.includes(OUTSIDE)), `missing marker for ${id}`);
  }
  assert.match(stdout, /entry-2 \| trusted message/);
  assert.doesNotMatch(stdout, /OUTSIDE_(BODY|TITLE|TASK|STUCK)_SENTINEL/);
  assert.ok(lines.every(line => line.startsWith('fleet: ')));
});

function assertNoKey(text) {
  // Avoid including test credentials even in a failing assertion's diagnostic.
  assert.ok(!text.includes(KEY), 'complete synthetic key leaked');
  assert.ok(!text.includes(SECRET), 'synthetic secret leaked');
}

for (const status of [401, 500]) {
  test(`HTTP ${status} reports only a safe reason, even when the response echoes the key`, async t => {
    const f = await fixture(t, () => ({ status, body: { error: KEY } }));
    await assert.rejects(() => f.run(), err => {
      assert.equal(err.code, 1);
      assertNoKey(err.stdout + err.stderr + err.message);
      assert.match(err.stdout, status === 401 ? /key refused \(401\)/ : /Wave answered 500/);
      return true;
    });
  });
}

test('MCP tool refusal must not echo the secret in a server-provided error code', async t => {
  const f = await fixture(t, () => ({ isError: true, data: { error: { code: SECRET } } }));
  const state = { next_seq: 0, tasks: new Set(), stuck: new Set(), fresh: true };
  const lines = [];
  // Check cycle's thrown error independently of the CLI's printed error.
  await assert.rejects(() => cycle({
    url: f.url, key: KEY, fetch: globalThis.fetch, rpc: 0, rooms: new Map(),
    statePath: f.statePath, once: true, fromStart: true, out: line => lines.push(line),
  }, state), err => {
    assertNoKey(err.message);
    return true;
  });
  assertNoKey(lines.join('\n'));
});

test('CLI output must not echo the secret in a server-provided error code', async t => {
  const f = await fixture(t, () => ({ isError: true, data: { error: { code: SECRET } } }));
  await assert.rejects(() => f.run(), err => {
    assert.equal(err.code, 1);
    assertNoKey(err.stdout + err.stderr + err.message);
    return true;
  });
});
