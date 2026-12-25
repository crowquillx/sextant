import assert from 'node:assert/strict';
import { test } from 'node:test';
import { gunzipSync } from 'node:zlib';
import { Storage } from '../fake-storage.js';
import { Prices } from '../src/prices.js';
import { KNOWN, documentedTypes } from '../src/types.js';

const MINUTE = 60_000;

/** A poe.ninja whose lists, leagues and moods the test sets. */
class Ninja {
  now = 1_800_000_000_000;
  asked = [];
  leagues = { poe1: ['Covens', 'Standard'], poe2: ['Dawn'] };
  docs = '<h1>Nothing to see</h1>';
  /** `type` → revision, where it is not 1. */
  revision = {};
  /** What to answer instead, for a path that contains the key. */
  instead = {};
  cache = { 'cache-control': 'public, max-age=1800, stale-while-revalidate=300', age: '600' };

  fetch = async (url, { headers }) => {
    const { pathname, searchParams } = new URL(url);
    this.asked.push(decodeURIComponent(url.replace('https://poe.ninja/', '')).replaceAll('+', ' '));
    await null;
    for (const [part, answer] of Object.entries(this.instead)) if (url.includes(part)) return answer();
    const type = searchParams.get('type');
    const body = type ? `${searchParams.get('league')} ${type} ${this.revision[type] ?? 1}` : pathname === '/docs/api' ? this.docs : JSON.stringify(this.leagues[pathname.slice(1, 5)].map((id) => ({ id, name: id })));
    const etag = `W/${body.replaceAll(/\W/g, '')}`;
    const answer = { ...this.cache, etag };
    // The tag has to come back exactly as it was given: poe.ninja's have no quotes.
    return headers['If-None-Match'] === etag ? new Response(null, { status: 304, headers: answer }) : new Response(body, { headers: answer });
  };

  /** The requests since the last call. */
  news() {
    return this.asked.splice(0);
  }
  lists() {
    return this.news().filter((a) => a.includes('overview'));
  }
}

function setUp(storage = new Storage(), ninja = new Ninja()) {
  const prices = new Prices({ storage, userAgent: 'test', fetch: ninja.fetch, now: () => ninja.now });
  return { storage, ninja, prices };
}

/** Asks until the league is complete, as index.js does. */
async function whole(prices, game, league) {
  for (let calls = 1; ; calls++) {
    assert.ok(calls < 10, 'never ends');
    const answer = await prices.league(game, league);
    if (!answer.more) return { ...answer, calls, ...(answer.pack && read(answer.pack())) };
  }
}

/** The manifest of a packed answer, and each list's text. */
function read(pack) {
  let at = pack.indexOf(10) + 1;
  const manifest = JSON.parse(new TextDecoder().decode(pack.subarray(0, at)));
  const texts = {};
  for (const l of manifest.lists) {
    const packed = pack.subarray(at, (at += l.size));
    assert.equal(l.encoding, l.size ? 'gzip' : undefined);
    texts[l.type] = l.size ? gunzipSync(packed).toString() : '';
  }
  assert.equal(at, pack.length);
  return { manifest, texts };
}

test('a league is fetched once, and poe.ninja asked for news every five minutes at most', async () => {
  const { ninja, prices } = setUp();
  const first = await whole(prices, 'poe1', 'Covens');
  assert.equal(first.calls, 2, 'fifty lists do not fit into one call');
  assert.deepEqual(Object.keys(first.texts), KNOWN.poe1.map((id) => id.split('/')[1]));
  assert.equal(first.texts.SkillGem, 'Covens SkillGem 1');
  const { size, ...currency } = first.manifest.lists[0];
  assert.deepEqual(currency, { type: 'Currency', endpoint: 'exchange', encoding: 'gzip' });
  assert.equal(first.behind, 0);
  const asked = ninja.lists();
  assert.equal(asked.length, 50);
  assert.equal(asked[0], 'poe1/api/economy/exchange/current/overview?league=Covens&type=Currency');
  assert.ok(asked.includes('poe1/api/economy/stash/current/item/overview?league=Covens&type=UniqueArmour'));

  // The cache they are from would keep them for another twenty minutes: others may not.
  ninja.revision.Currency = 2;
  ninja.now += 4 * MINUTE;
  assert.equal((await whole(prices, 'poe1', 'Covens')).tag, first.tag);
  assert.deepEqual(ninja.lists(), []);
  ninja.now += 1 * MINUTE;
  const second = await whole(prices, 'poe1', 'Covens');
  assert.equal(second.texts.Currency, 'Covens Currency 2');
  assert.equal(second.texts.SkillGem, 'Covens SkillGem 1');
  assert.notEqual(second.tag, first.tag);
  assert.equal(ninja.lists().length, 50);

  // Nothing new: asked again, and the answer keeps its tag.
  ninja.now += 5 * MINUTE;
  assert.equal((await whole(prices, 'poe1', 'Covens')).tag, second.tag);
  assert.equal(ninja.lists().length, 50);
});

test('copies outlive the object that fetched them', async () => {
  const { storage, ninja, prices } = setUp();
  const before = await whole(prices, 'poe2', 'Dawn');
  ninja.news();
  const after = await whole(setUp(storage, ninja).prices, 'poe2', 'Dawn');
  assert.deepEqual(ninja.lists(), []);
  assert.equal(after.tag, before.tag);
  assert.deepEqual(after.texts, before.texts);
  // And a changed list is stored with its new tag.
  ninja.revision.Runes = 2;
  ninja.now += 5 * MINUTE;
  const changed = await whole(prices, 'poe2', 'Dawn');
  assert.deepEqual((await whole(setUp(storage, ninja).prices, 'poe2', 'Dawn')).texts, changed.texts);
  assert.equal(changed.texts.Runes, 'Dawn Runes 2');
});

test('everyone who asks at once waits for the same requests', async () => {
  const { ninja, prices } = setUp();
  const all = await Promise.all(Array.from({ length: 20 }, () => whole(prices, 'poe1', 'Covens')));
  assert.equal(ninja.lists().length, 50);
  assert.equal(new Set(all.map((a) => a.tag)).size, 1);
});

test('when poe.ninja is down the copies stay, with how long that has been so', async () => {
  const { ninja, prices } = setUp();
  const before = await whole(prices, 'poe1', 'Covens');
  ninja.news();
  ninja.instead['poe.ninja'] = () => new Response('', { status: 502 });
  ninja.now += 10 * MINUTE;
  const down = await whole(prices, 'poe1', 'Covens');
  assert.deepEqual([down.tag, down.behind, down.problem], [before.tag, 5 * 60, 502]);
  assert.deepEqual(ninja.lists(), ['poe1/api/economy/exchange/current/overview?league=Covens&type=Currency'], 'one request shows it');
  await whole(prices, 'poe1', 'Covens');
  assert.deepEqual(ninja.news(), [], 'left alone for a minute');
  // Not reachable at all.
  ninja.instead['poe.ninja'] = () => Promise.reject(new Error('no route'));
  ninja.now += 60 * MINUTE;
  const gone = await whole(prices, 'poe1', 'Covens');
  assert.deepEqual([gone.tag, gone.behind], [before.tag, 65 * 60]);
  assert.ok(ninja.news().length <= 2);
  // Back again.
  ninja.instead = {};
  ninja.revision.Currency = 2;
  ninja.now += 31 * MINUTE;
  const back = await whole(prices, 'poe1', 'Covens');
  assert.deepEqual([back.behind, back.problem, back.texts.Currency], [0, undefined, 'Covens Currency 2']);
});

test('an outage the league list shows first is reported too', async () => {
  const { ninja, prices } = setUp();
  // As index.js answers a call for prices.
  const ask = async () => {
    await prices.leagues('poe1');
    const { behind, problem } = await whole(prices, 'poe1', 'Covens');
    return [behind, problem];
  };
  assert.deepEqual(await ask(), [0, undefined]);
  ninja.instead['poe.ninja'] = () => new Response('', { status: 502 });
  ninja.now += 10 * MINUTE;
  assert.deepEqual(await ask(), [5 * 60, 502]);
  ninja.instead['poe.ninja'] = () => Promise.reject(new Error('no route'));
  ninja.now += 60 * MINUTE;
  assert.deepEqual(await ask(), [65 * 60, 504]);
  ninja.instead = {};
  ninja.now += 2 * MINUTE;
  assert.deepEqual(await ask(), [0, undefined]);
});

test('without any copy the failure is the answer', async () => {
  const { ninja, prices } = setUp();
  ninja.instead.overview = () => new Response('', { status: 500 });
  assert.equal((await prices.league('poe1', 'Covens')).failed, 500);
  ninja.instead.leagues = () => new Response('<html>maintenance</html>');
  assert.equal((await prices.leagues('poe1')).failed, 502);
  ninja.instead = {};
  ninja.now += 2 * MINUTE;
  assert.deepEqual((await prices.leagues('poe1')).names, ['Covens', 'Standard']);
  assert.ok((await whole(prices, 'poe1', 'Covens')).pack);
});

test('a wait poe.ninja asks for is kept', async () => {
  const { ninja, prices } = setUp();
  ninja.instead['type=Oil'] = () => new Response('', { status: 429, headers: { 'retry-after': '300' } });
  const limited = await whole(prices, 'poe1', 'Covens');
  const asked = ninja.lists().length;
  assert.ok(asked < 20, `${asked} requests`);
  // What was not reached is said to be missing for a reason, and is fetched after the wait.
  assert.equal(limited.manifest.lists.find((l) => l.type === 'Oil').failed, 429);
  assert.equal(limited.manifest.lists.find((l) => l.type === 'SkillGem').failed, 503);
  ninja.instead = {};
  ninja.now += 4 * MINUTE;
  await whole(prices, 'poe1', 'Covens');
  assert.deepEqual(ninja.lists(), []);
  ninja.now += 2 * MINUTE;
  const rest = await whole(prices, 'poe1', 'Covens');
  assert.ok(rest.manifest.lists.every((l) => l.size && !l.failed));
  assert.equal(ninja.lists().length, 50);
});

test('one list that fails costs nothing else, and is named when it has failed for long', async () => {
  const { ninja, prices } = setUp();
  await whole(prices, 'poe1', 'Covens');
  ninja.instead['type=Beast'] = () => new Response('', { status: 500 });
  const beast = (a) => a.manifest.lists.find((l) => l.type === 'Beast');
  ninja.revision.Map = 2;
  ninja.now += 5 * MINUTE;
  const soon = await whole(prices, 'poe1', 'Covens');
  assert.deepEqual([soon.texts.Beast, soon.texts.Map, beast(soon).failed, soon.behind], ['Covens Beast 1', 'Covens Map 2', undefined, 0]);
  ninja.now += 61 * MINUTE;
  const late = await whole(prices, 'poe1', 'Covens');
  assert.deepEqual([late.texts.Beast, beast(late).failed, late.behind], ['Covens Beast 1', 500, 0]);
  // Asked for less and less often, half an hour apart at most.
  ninja.news();
  for (let minute = 0; minute < 120; minute++) {
    ninja.now += MINUTE;
    await whole(prices, 'poe1', 'Covens');
  }
  const tries = ninja.lists().filter((a) => a.includes('Beast')).length;
  assert.ok(tries >= 4 && tries <= 8, `${tries} tries in two hours`);
});

test('a list poe.ninja does not have is empty, and no failure', async () => {
  const { ninja, prices } = setUp();
  const before = await whole(prices, 'poe2', 'Dawn');
  ninja.instead['type=Idols'] = () => new Response('', { status: 404 });
  ninja.now += 5 * MINUTE;
  const after = await whole(prices, 'poe2', 'Dawn');
  assert.deepEqual(after.manifest.lists.find((l) => l.type === 'Idols'), { type: 'Idols', endpoint: 'exchange', size: 0 });
  assert.notEqual(after.tag, before.tag);
});

test('a copy poe.ninja is about to renew is asked for again sooner', async () => {
  // Seconds between two requests for a list, by what the cache says about its copy.
  const pause = async (cache) => {
    const { ninja, prices } = setUp();
    ninja.cache = cache;
    await whole(prices, 'poe2', 'Dawn');
    ninja.news();
    for (let waited = 10; ; waited += 10) {
      ninja.now += MINUTE / 6;
      await whole(prices, 'poe2', 'Dawn');
      if (ninja.lists().length) return waited;
    }
  };
  assert.equal(await pause({ 'cache-control': 'public, max-age=1800', age: '1680' }), 120);
  assert.equal(await pause({ 'cache-control': 'public, max-age=1800', age: '1795' }), 60);
  assert.equal(await pause({ 'cache-control': 'public, max-age=1800', age: '1950' }), 60, 'out of date already');
  assert.equal(await pause({ 'cache-control': 'public, max-age=1800' }), 300);
  assert.equal(await pause({ 'cache-control': 'no-cache' }), 300);
});

test('leagues come and go with poe.ninja', async () => {
  const { storage, ninja, prices } = setUp();
  assert.deepEqual(JSON.parse((await prices.leagues('poe1')).text), [{ id: 'Covens', name: 'Covens' }, { id: 'Standard', name: 'Standard' }]);
  await whole(prices, 'poe1', 'Covens');
  await whole(prices, 'poe1', 'Standard');
  ninja.leagues.poe1 = ['Harbingers', 'Standard'];
  ninja.now += 31 * MINUTE;
  assert.deepEqual((await prices.leagues('poe1')).names, ['Harbingers', 'Standard']);
  const kept = [...storage.kept.keys()];
  assert.ok(!kept.some((k) => k.includes('Covens')), 'the league that is over is forgotten');
  assert.equal(kept.filter((k) => k.includes('/Standard')).length, 51);
  assert.equal((await whole(prices, 'poe1', 'Harbingers')).texts.Currency, 'Harbingers Currency 1');
  // A list without leagues, or a page, changes nothing.
  ninja.instead.leagues = () => new Response('[]');
  ninja.now += 31 * MINUTE;
  assert.deepEqual((await prices.leagues('poe1')).names, ['Harbingers', 'Standard']);
});

const DOCS = `
  <a href="#x">Exchange overview</a>
  <code><span>GET</span> /poe1/api/economy/exchange/current/overview<span>?league={league}</span></code>
  <h3>Query parameters</h3><table><tr><td class="a"><code class="b">league</code></td></tr></table>
  <h3 class="c">Accepted <code>type</code> values</h3>
  <h4>PoE 1</h4><table><tr><td class="a"><code class="b">Currency</code></td><td>Currency</td></tr><tr><td><code>Seed</code></td></tr></table>
  <h4>PoE 2</h4><table><tr><td><code>Currency</code></td></tr></table>
  <h3>Response <code>lines[]</code></h3><table><tr><td><code>primaryValue</code></td></tr></table>
  <code>/poe1/api/economy/stash/current/item/overview</code>
  <h3>Accepted <code>type</code> values</h3>
  <h4>PoE 1</h4><table><tr><td><code>BaseType</code></td></tr><tr><td><code>UniqueBoat</code></td></tr></table>
  <h4>PoE 2</h4><table><tr><td><code>UniqueBoats</code></td></tr></table>
  <code>/poe1/api/economy/stash/current/currency/overview</code>
  <h3>Accepted <code>type</code> values</h3><h4>PoE 1</h4><table><tr><td><code>Fragment</code></td></tr></table>`;

test('kinds of items poe.ninja adds are found in its documentation', async () => {
  assert.deepEqual(documentedTypes(DOCS), { poe1: ['exchange/Currency', 'exchange/Seed', 'stash/UniqueBoat'], poe2: ['exchange/Currency', 'stash/UniqueBoats'] });
  const { ninja, prices } = setUp();
  assert.equal((await whole(prices, 'poe1', 'Covens')).manifest.lists.length, 50);
  ninja.docs = DOCS;
  ninja.now += 25 * 60 * MINUTE;
  const grown = await whole(prices, 'poe1', 'Covens');
  assert.deepEqual([grown.texts.Seed, grown.texts.UniqueBoat], ['Covens Seed 1', 'Covens UniqueBoat 1']);
  assert.equal(grown.calls, 3);
  ninja.news();
  await whole(prices, 'poe1', 'Covens');
  assert.deepEqual(ninja.news(), [], 'the page is read once a day');
  // The page becomes unreadable: what it said before still holds.
  ninja.docs = '';
  ninja.now += 25 * 60 * MINUTE;
  assert.equal((await whole(prices, 'poe1', 'Covens')).manifest.lists.length, 52);
});
