import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { test } from 'node:test';
import * as binding from '../index.js';

test('Node loads every runtime export declared by NAPI-RS', async () => {
  const declarations = await readFile(new URL('../index.d.ts', import.meta.url), 'utf8');
  const symbols = Array.from(declarations.matchAll(/^export declare (?:class|function|const) (\w+)/gm), (match) => match[1]);
  assert.deepEqual(Object.keys(binding).sort(), symbols.sort());
  for (const [name, value] of Object.entries(binding)) {
    assert.notEqual(value, undefined, name);
  }
  assert.equal(binding.__napiBindingTarget, 'native');
});

test('the native binding delivers JSON to a loopback fixture', { timeout: 10000 }, async (t) => {
  const requests: { method?: string; url?: string; body: string }[] = [];
  const server = createServer(async (req, res) => {
    let body = '';
    for await (const chunk of req.setEncoding('utf8')) body += chunk;
    requests.push({ method: req.method, url: req.url, body });
    res.writeHead(200, { 'Content-Type': 'application/json' }).end('{}');
  });
  server.listen(0, '127.0.0.1');
  t.after(() => {
    server.close();
  });
  await once(server, 'listening');
  const address = server.address();
  assert(address && typeof address !== 'string');

  const app = new binding.Apprise();
  t.after(() => app.close());
  assert(app.add(`json://127.0.0.1:${address.port}/fixture`));
  const result = await app.notify('local only');
  assert.equal(result.status, 'success');
  assert.equal(result.succeeded, 1);
  assert.equal(requests.length, 1);
  const [request] = requests;
  assert(request);
  assert.equal(request.method, 'POST');
  assert.equal(request.url, '/fixture');
  assert.equal(JSON.parse(request.body).message, 'local only');
});
