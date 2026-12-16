import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Storage } from '../fake-storage.js';
import { Counts, summary } from '../src/counts.js';
import { page } from '../src/page.js';

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;

function setUp(storage = new Storage()) {
  // A Wednesday, 12:07.
  const clock = { now: Date.parse('2026-12-16T12:07:00Z'), jobs: [] };
  const counts = new Counts({ storage, now: () => clock.now, later: (job) => clock.jobs.push(job) });
  return { storage, clock, counts };
}

const today = async (counts) => (await counts.days(1))[0].sums;

test('sums are written once for many requests, and added to what is there', async () => {
  const { storage, clock, counts } = setUp();
  for (let i = 0; i < 100; i++) counts.add('calls');
  assert.equal(clock.jobs.length, 1);
  assert.equal(storage.kept.size, 0);
  await clock.jobs.pop()();
  assert.deepEqual(storage.kept.get('counts/2026-12-16'), { calls: 100 });
  counts.add('calls');
  counts.add('ninja/new', 2);
  assert.equal(clock.jobs.length, 1, 'the next write is planned');
  // The object was started anew.
  const again = setUp(storage).counts;
  again.add('calls');
  await Promise.all([counts.write(), counts.write()]);
  await again.write();
  assert.deepEqual(storage.kept.get('counts/2026-12-16'), { calls: 102, 'ninja/new': 2 });
});

test('a failed write is followed by others', async () => {
  const { storage, clock, counts } = setUp();
  const put = storage.put;
  storage.put = () => Promise.reject(new Error('full'));
  counts.add('calls');
  await assert.rejects(counts.write());
  storage.put = put;
  counts.add('calls');
  assert.equal(clock.jobs.length, 2);
  assert.equal((await today(counts)).calls, 1);
});

test('midnight starts a new day, and old days go', async () => {
  const { storage, clock, counts } = setUp();
  counts.add('calls');
  clock.now += 13 * 60 * MINUTE;
  counts.add('calls');
  const days = await counts.days(3);
  assert.deepEqual(days.map((d) => [d.date, d.sums.calls]), [['2026-12-17', 1], ['2026-12-16', 1], ['2026-12-15', undefined]]);
  clock.now += 761 * DAY;
  counts.add('calls');
  await counts.write();
  assert.deepEqual([...storage.kept.keys()], ['counts/2029-01-16']);
});

test('only what the app sends is taken for a report', async () => {
  const { counts } = setUp();
  assert.ok(counts.addReport('{"week":true,"month":false}'));
  assert.ok(counts.addReport('{"week":false,"month":false,"sites":{"www.pathofexile.com":120,"build-sites":2}}'));
  assert.ok(counts.addReport('{"week":false,"month":false,"sites":{}}'));
  for (const wrong of [
    '', 'null', '[]', '7', '{"week":true}', '{"week":1,"month":true}',
    '{"week":true,"month":true,"name":"Zap"}',
    '{"week":true,"month":true,"sites":{"example.com":1}}',
    '{"week":true,"month":true,"sites":{"other":-1}}',
    '{"week":true,"month":true,"sites":{"other":1e9}}',
    '{"week":true,"month":true,"sites":{"other":"1"}}',
    '{"week":true,"month":true,"sites":["other"]}',
    '{"week":true,"month":true,"sites":{"__proto__":1}}',
  ]) assert.equal(counts.addReport(wrong), false, wrong);
  assert.deepEqual(await today(counts), { 'people/day': 3, 'people/week': 1, sampled: 2, 'site/www.pathofexile.com': 120, 'site/build-sites': 2 });
});

test('the numbers page', async () => {
  const { clock, counts } = setUp();
  // Three copies from 11:52 on, a fourth for one quarter of an hour; one of them plays PoE 2.
  clock.now = Date.parse('2026-12-16T11:52:00Z');
  for (const game of ['poe1', 'poe1', 'poe2', 'poe1']) counts.addOpen(game);
  clock.now += 15 * MINUTE;
  for (const game of ['poe1', 'poe1', 'poe2']) counts.addOpen(game);
  counts.add('calls', 9);
  for (const [name, n] of [['ninja/same', 40], ['ninja/new', 9], ['ninja/failed', 1]]) counts.add(name, n);
  counts.addReport('{"week":true,"month":false,"sites":{"www.pathofexile.com":100}}');
  counts.addReport('{"week":false,"month":false,"sites":{"www.pathofexile.com":50,"other":1}}');
  // Earlier this week, last week, and last month.
  const then = clock.now;
  for (const [ago, name] of [[2, 'people/week'], [3, 'people/week'], [2, 'people/month'], [15, 'people/month'], [16, 'people/month']]) {
    clock.now = then - ago * DAY;
    counts.add(name);
  }
  clock.now = then;
  const all = summary(await counts.days(62), clock.now);
  assert.deepEqual(all.perDay[0], { date: '2026-12-16', calls: 9, poe1: 5, poe2: 2, peak: 4, hours: 1.75, asked: 50, fresh: 9, failed: 1, people: 2 });
  assert.equal(all.openNow, 4, 'the quarter of an hour before the running one');
  assert.deepEqual(all.people, { day: 2, week: 2, month: 2 });
  assert.deepEqual(all.sites, [{ site: 'www.pathofexile.com', requests: 150, each: 75 }, { site: 'other', requests: 1, each: 0.5 }]);
  const html = page(all);
  for (const part of ['4 at once', '1.8 hours of use', 'under 0.1% of the 100,000', '<td>75</td><td>150</td>']) assert.ok(html.includes(part), part);
  // Nothing counted yet, and just after midnight.
  clock.now = Date.parse('2026-12-17T00:01:00Z');
  assert.equal(summary(await counts.days(62), clock.now).openNow, 0);
  assert.ok(page(summary(await setUp().counts.days(62), clock.now)).includes('Nobody has sent a report yet'));
});
