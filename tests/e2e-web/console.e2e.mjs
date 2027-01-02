/** `atto-debug web` in real browsers, attached to a live demo runtime. */
import test, { before, after } from 'node:test';
import assert from 'node:assert/strict';
import { ENGINES, build, openPage, start } from './harness.mjs';

// Shown in every table of the console, so it must come out as text.
const HOSTILE = '<img src=x onerror=alert(1)>';
let bin;
before(() => { bin = build('cli/Cargo.toml', 'atto-debug'); });

async function startDemo(t, instance, env = {}) {
  const demo = await start(bin, ['demo-target', '--listen', 'tcp:127.0.0.1:0', '--instance', instance,
    '--duration', '120', '--storm-every', '50'], /ATTO_DEBUG_LISTENING (\S+)/, env);
  t.after(demo.stop);
  return demo;
}
async function consoleOn(t, demo, flags = []) {
  const web = await start(bin, ['web', demo.match[1], '--port', '0', ...flags],
    /(http:\/\/127\.0\.0\.1:\d+)\/#token=([0-9a-f]{32})/);
  t.after(web.stop);
  return { url: web.match[0], origin: web.match[1], token: web.match[2], demo };
}
const consoleFor = async (t, { instance = 'web-e2e', flags = [], env = {} } = {}) =>
  consoleOn(t, await startDemo(t, instance, env), flags);
const command = async (page, text) => {
  await page.fill('#cmd', text);
  await page.click('#f button');
};
const eventually = (page, selector, pattern) => page.waitForFunction(
  ([where, source]) => new RegExp(source).test(document.querySelector(where).textContent),
  [selector, pattern.source], { timeout: 20_000 });

for (const engine of ENGINES) {
  test(engine + ': add a trace, watch its events arrive, remove it', async t => {
    const { url } = await consoleFor(t);
    const page = await openPage(t, engine);
    await page.goto(url);
    await eventually(page, '#summary', /1 instance\(s\)/);
    await eventually(page, '#inst', /web-e2e/);

    await command(page, 'trace fn:Worker.respond where "status == 200" ttl 60 id seen');
    await eventually(page, '#patches', /seen/);
    await eventually(page, '#events', /Worker\.respond/);
    const lines = (await page.locator('#events').textContent()).split('\n').filter(line => line.includes('Worker.respond'));
    for (const line of lines) assert.match(line, /status=200\b/, 'the where clause filters what the console shows');

    await command(page, 'rm seen');
    await page.waitForFunction(() => !document.querySelector('#patches').textContent.includes('seen'), null, { timeout: 20_000 });
    assert.deepEqual(page.problems, []);
  });
}

test('supervisor boundaries appear after they are switched on', async t => {
  const { url } = await consoleFor(t);
  const page = await openPage(t, ENGINES[0]);
  await page.goto(url);
  await eventually(page, '#bound', /off/);
  await command(page, 'boundaries on');
  await eventually(page, '#bound', /monitoring/);
  await eventually(page, '#bound', /\/root\/http\/pool[\s\S]*\/root\/db/);
});

test('a mistyped command shows the error and changes nothing', async t => {
  const { url } = await consoleFor(t);
  const page = await openPage(t, ENGINES[0]);
  await page.goto(url);
  await eventually(page, '#summary', /1 instance/);
  await command(page, 'trcae fn:Worker.respond');
  await page.waitForSelector('#out.bad');
  assert.match(await page.locator('#out').textContent(), /unknown or incomplete command `trcae`/);
  // These two reach the runtime, which refuses them and is rolled back.
  await command(page, 'trace fn:Worker.respond where "status ==="');
  await eventually(page, '#out', /Worker\.respond: unexpected character[\s\S]*ROLLED BACK/);
  await command(page, 'trace fn:NoSuchFunction');
  await eventually(page, '#out', /selects no sites[\s\S]*ROLLED BACK/);
  await eventually(page, '#inst', /0\/9/);
});

test('--read-only refuses every change but still answers questions', async t => {
  const { url } = await consoleFor(t, { flags: ['--read-only'] });
  const page = await openPage(t, ENGINES[0]);
  await page.goto(url);
  await eventually(page, '#summary', /read-only/);
  for (const change of ['trace fn:Worker.respond', 'log fn:Worker.respond "x"', 'count fn:Worker.respond',
    'boundaries on', 'jit on threshold 0', 'rm all']) {
    await command(page, 'info');
    await page.waitForSelector('#out:not(.bad)');
    await command(page, change);
    await page.waitForSelector('#out.bad');
    assert.match(await page.locator('#out').textContent(), /read-only/, change);
  }
  await command(page, 'sites');
  await eventually(page, '#out', /Worker\.query_db/);
  await eventually(page, '#inst', /0\/9/);
});

test('an instance name containing markup is displayed as text', async t => {
  const { url } = await consoleFor(t, { instance: HOSTILE });
  const page = await openPage(t, ENGINES[0]);
  await page.goto(url);
  await command(page, 'trace fn:Worker.respond ttl 60 id t1');
  await eventually(page, '#events', /Worker\.respond/);
  await eventually(page, '#patches', /t1/);
  assert.match(await page.locator('#inst').textContent(), /<img src=x onerror=alert\(1\)>/);
  assert.equal(await page.locator('img').count(), 0);
  assert.deepEqual(page.problems, []);
});

test('the console says so when the runtime it watches goes away', async t => {
  const { url, demo } = await consoleFor(t);
  const page = await openPage(t, ENGINES[0]);
  await page.goto(url);
  await eventually(page, '#inst', /web-e2e/);
  await demo.stop();
  await page.waitForSelector('#inst .bad', { timeout: 20_000 });
});

test('another website cannot read or drive the console', async t => {
  const { origin, token } = await consoleFor(t);
  assert.equal((await fetch(origin + '/api/state')).status, 401, 'no token');
  assert.equal((await fetch(origin + '/api/state', { headers: { 'x-atto-debug-token': 'f'.repeat(32) } })).status, 401);
  assert.equal((await fetch(origin + '/api/state', { headers: { 'x-atto-debug-token': token } })).status, 200);

  // A page on another origin that somehow knows the token still gets nothing.
  const page = await openPage(t, ENGINES[0]);
  await page.route('http://attacker.test/', route => route.fulfill({ contentType: 'text/html', body: '<h1>attacker</h1>' }));
  await page.goto('http://attacker.test/');
  const outcome = await page.evaluate(async ([target, secret]) => {
    try { return await (await fetch(target + '/api/state', { headers: { 'X-Atto-Debug-Token': secret } })).text(); }
    catch { return 'blocked'; }
  }, [origin, token]);
  assert.equal(outcome, 'blocked');
});

test('a held thread shows its variables, can be evaluated and runs on', async t => {
  const { url } = await consoleFor(t, { env: { ATTO_DEBUG_BREAK: '1' } });
  const page = await openPage(t, ENGINES[0]);
  await page.goto(url);
  await eventually(page, '#inst', /allowed/);
  await command(page, 'break fn:Worker.respond where status == 200 hold 60');
  await eventually(page, '#stops', /Worker\.respond[\s\S]*status\s*200/);
  await page.fill('.eval input', 'status >= 200');
  await page.click('.eval button');
  await eventually(page, '[data-answer]', /^true/);
  await page.click('#patches [data-remove]');
  await eventually(page, '#stops', /No thread is held/);
  assert.deepEqual(page.problems, []);
});

test('a console that only watches offers Resume and no other control', async t => {
  const demo = await startDemo(t, 'watched', { ATTO_DEBUG_BREAK: '1' });
  const controlling = await consoleOn(t, demo), watching = await consoleOn(t, demo, ['--observe']);
  const page = await openPage(t, ENGINES[0]), other = await openPage(t, ENGINES[0]);
  await page.goto(controlling.url);
  await command(page, 'break fn:Worker.respond hold 60');
  await other.goto(watching.url);
  await eventually(other, '#summary', /watching/);
  await other.waitForSelector('[data-run=resume]');
  assert.equal(await other.locator('[data-run=step], [data-remove]').count(), 0);
  await other.click('[data-run=resume]');
  await eventually(other, '#out', /resumed \d+/);
  assert.deepEqual([...page.problems, ...other.problems], []);
});
