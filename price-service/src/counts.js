// How much the service is used: sums per day, and nothing about who asked.
//
// A day is one row of named sums. What is added is first gathered in memory and written every
// half minute: a row per request would use up what the free plan allows to be written.

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const WRITE_AFTER = MINUTE / 2;
/** Sums are deleted after 25 months, the longest France's CNIL recommends for usage statistics. */
const KEPT_DAYS = 760;
/** An open copy of Sextant asks for prices this often (`DEFAULT_PRICE_MAX_AGE` in cache.rs). */
const ASKS_EVERY = 15 * MINUTE;

/** What a report of the app may name (`SITES` in crates/sextant-net/src/usage.rs). */
const SITES = new Set([
  'www.pathofexile.com', 'web.poecdn.com', 'www.poeprices.info', 'repoe-fork.github.io', 'raw.githubusercontent.com', 'api.github.com',
  'assets.poe.ninja', 'api.telegram.org', 'discord.com', 'build-sites', 'other',
]);
/** No copy of Sextant gets anywhere near this many requests between two reports. */
const MOST = 50_000;

const key = (time) => `counts/${new Date(time).toISOString().slice(0, 10)}`;

export class Counts {
  /** Day key → name → what came on top since the last write. */
  #fresh = new Map();
  #waiting = false;
  #writing = Promise.resolve();

  /** `storage` is a Durable Object's; `now` and `later` are replaced in tests. */
  constructor({ storage, now = Date.now, later = (job, ms) => setTimeout(job, ms) }) {
    Object.assign(this, { storage, now, later });
  }

  add(name, n = 1) {
    const day = key(this.now());
    if (!this.#fresh.has(day)) this.#fresh.set(day, {});
    const sums = this.#fresh.get(day);
    sums[name] = (sums[name] ?? 0) + n;
    if (this.#waiting) return;
    this.#waiting = true;
    this.later(() => this.write().catch((e) => console.error(e)), WRITE_AFTER);
  }

  /** An open copy asked for prices. */
  addOpen(game) {
    this.add(`prices/${game}`);
    this.add(`open/${Math.floor((this.now() % DAY) / ASKS_EVERY)}`);
  }

  /** A report a player has switched on. Returns whether it is one. */
  addReport(text) {
    const report = readReport(text);
    if (!report) return false;
    this.add('people/day');
    if (report.week) this.add('people/week');
    if (report.month) this.add('people/month');
    if (report.sites) {
      this.add('sampled');
      for (const [site, n] of Object.entries(report.sites)) this.add(`site/${site}`, n);
    }
    return true;
  }

  /** Adds what came in since the last time to the stored sums. One after the other. */
  write() {
    return (this.#writing = this.#writing.catch(() => {}).then(async () => {
      this.#waiting = false;
      for (const [day, sums] of [...this.#fresh]) {
        this.#fresh.delete(day);
        const held = await this.storage.get(day);
        if (!held) await this.#forgetOld();
        const row = held ?? {};
        for (const [name, n] of Object.entries(sums)) row[name] = (row[name] ?? 0) + n;
        await this.storage.put(day, row);
      }
    }));
  }

  async #forgetOld() {
    const oldest = key(this.now() - KEPT_DAYS * DAY);
    const old = [...(await this.storage.list({ prefix: 'counts/' })).keys()].filter((day) => day < oldest);
    if (old.length) await this.storage.delete(old);
  }

  /** The last `days` days, today first: `[{ date, sums }]`, days without any request included. */
  async days(days) {
    await this.write();
    const rows = await this.storage.list({ prefix: 'counts/' });
    return Array.from({ length: days }, (_, ago) => {
      const day = key(this.now() - ago * DAY);
      return { date: day.slice('counts/'.length), sums: rows.get(day) ?? {} };
    });
  }
}

/** `{ week, month, sites }`, or null for anything the app would not send. */
function readReport(text) {
  let said;
  try {
    said = JSON.parse(text);
  } catch {
    return null;
  }
  const { week, month, sites, ...rest } = said ?? {};
  if (typeof week !== 'boolean' || typeof month !== 'boolean' || Object.keys(rest).length) return null;
  if (sites === undefined) return { week, month };
  if (typeof sites !== 'object' || sites === null || Array.isArray(sites)) return null;
  const fine = Object.entries(sites).every(([site, n]) => SITES.has(site) && Number.isInteger(n) && n > 0 && n <= MOST);
  return fine ? { week, month, sites } : null;
}

/** What the rows say, worked out for the numbers page: `days` as `Counts.days` gives them. */
export function summary(days, now) {
  const sum = (sums, prefix) => Object.entries(sums).reduce((n, [name, v]) => n + (name.startsWith(prefix) ? v : 0), 0);
  const perDay = days.map(({ date, sums }) => {
    const open = Object.entries(sums).filter(([name]) => name.startsWith('open/')).map(([, n]) => n);
    return {
      date,
      calls: sums.calls ?? 0,
      poe1: sums['prices/poe1'] ?? 0,
      poe2: sums['prices/poe2'] ?? 0,
      peak: Math.max(0, ...open),
      hours: (open.reduce((a, b) => a + b, 0) * ASKS_EVERY) / (60 * MINUTE),
      asked: sum(sums, 'ninja/'),
      fresh: sums['ninja/new'] ?? 0,
      failed: sums['ninja/failed'] ?? 0,
      people: sums['people/day'] ?? 0,
    };
  });
  // The quarter of an hour that is over: the running one is not complete yet.
  const before = new Date(now - ASKS_EVERY);
  const slot = Math.floor((before.getTime() % DAY) / ASKS_EVERY);
  const openNow = days.find((d) => d.date === before.toISOString().slice(0, 10))?.sums[`open/${slot}`] ?? 0;
  const month = new Date(now).toISOString().slice(0, 7);
  const monday = new Date(now - ((Math.floor(now / DAY) + 3) % 7) * DAY).toISOString().slice(0, 10);
  const marks = (name, since) => days.filter((d) => d.date >= since).reduce((n, d) => n + (d.sums[name] ?? 0), 0);
  const last = days.slice(0, 30);
  const sampled = last.reduce((n, d) => n + (d.sums.sampled ?? 0), 0);
  const sites = [...SITES]
    .map((site) => ({ site, requests: last.reduce((n, d) => n + (d.sums[`site/${site}`] ?? 0), 0) }))
    .filter((s) => s.requests)
    .map((s) => ({ ...s, each: s.requests / sampled }))
    .sort((a, b) => b.requests - a.requests);
  return { perDay, openNow, people: { day: perDay[0].people, week: marks('people/week', monday), month: marks('people/month', `${month}-01`) }, sampled, sites };
}
