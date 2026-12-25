// Copies of poe.ninja's price lists, kept equal to what poe.ninja serves.
//
// Before anyone gets a list, poe.ninja is asked whether it has a newer one, unless that was
// done in the last few minutes (`TRUSTED`). Nobody's absence costs it a request. The request
// names the copy held (`If-None-Match`), so an unchanged list costs nothing. Lists are packed
// once, when they change, and are not read.

import { ENDPOINTS, KNOWN, documentedTypes } from './types.js';

const ORIGIN = 'https://poe.ninja';
const SECOND = 1000;
const MINUTE = 60 * SECOND;

/** Lists asked for in one call of `league`. Cloudflare's free plan allows a call 50 requests. */
const STEP = 25;
/** Requests to poe.ninja at the same time. */
const PARALLEL = 4;
/**
 * For how long a list is sent out without asking poe.ninja again. Its caches state up to 30
 * minutes, but that is how long one of them keeps its copy: they run out at different times, so
 * another one already has the next version. Its documentation says to expect about 5 minutes, and
 * that asking more often than every few is of no use.
 */
const TRUSTED = 5 * MINUTE;
/** A list that cannot be renewed is reported as failing once its copy has been out of date this long. */
const TOLERATED = 60 * MINUTE;

export class Prices {
  /** poe.ninja asked to be left alone until then, or does not answer. */
  #holdUntil = 0;
  /** The status that led to it. */
  #holdStatus;
  /** `game/league` → `{ lists, bodies, step }`. */
  #leagues = new Map();

  /** `storage` is a Durable Object's; `fetch`, `now` and `pause` are replaced in tests. */
  constructor({ storage, userAgent, fetch, now = Date.now, pause = (ms) => new Promise((done) => setTimeout(done, ms)) }) {
    Object.assign(this, { storage, userAgent, fetch, now, pause });
  }

  // ---- what is asked of the service -----------------------------------------------------------

  /** poe.ninja's league list of a game, as it is: `{ text, names }`, or `{ failed }`. */
  async leagues(game) {
    const key = `leagues/${game}`;
    const held = await this.storage.get(key);
    if (held && (held.due > this.now() || this.#holding())) return held;
    const answer = await this.#ask(`/${game}/api/economy/leagues`, held?.tag);
    const due = this.now() + trusted(answer.headers);
    if (answer.status === 304) return this.#keep(key, { ...held, due });
    const text = answer.status === 200 ? new TextDecoder().decode(answer.body) : '';
    const names = leagueNames(text);
    // An empty list, or a page that is none, says nothing about the leagues there are.
    if (!names.length) {
      const failed = answer.status === 200 ? 502 : answer.status;
      this.#hold(MINUTE, failed);
      return held ?? { failed };
    }
    for (const gone of (await this.storage.list({ prefix: `lists/${game}/` })).keys()) {
      const league = gone.slice(`lists/${game}/`.length);
      if (!names.includes(league)) await this.#forget(`${game}/${league}`);
    }
    return this.#keep(key, { tag: answer.headers.get('etag'), due, text, names });
  }

  /**
   * Every price list of a league:
   *
   * - `{ more: true }`: not all lists have been asked for yet; call again,
   * - `{ failed }`: the status poe.ninja answered with, when there is nothing to show instead,
   * - `{ tag, pack, behind, problem }`: `pack()` is the packed document (see README.md). `behind`
   *   is for how many seconds it has been unknown whether poe.ninja has something newer: 0
   *   unless poe.ninja stopped answering, and `problem` is then the status it answers with.
   */
  async league(game, name) {
    const league = await this.#open(game, name, await this.#types(game));
    // Everyone who asks meanwhile waits for the same step.
    league.step ??= this.#step(league).finally(() => (league.step = null));
    if (await league.step) return { more: true };

    const { lists, bodies } = league;
    const currency = lists['exchange/Currency'];
    // Every price is converted with the currency rates: without them the rest is of no use.
    if (!currency.until) return { failed: currency.status ?? 503 };
    const behind = (l) => (l.fails || !l.until ? Math.max(this.now() - (l.until ?? 0), 0) : 0);
    // While poe.ninja is left alone, currency can run out without having been asked for.
    const waiting = currency.until <= this.now() && this.#holding();
    const manifest = JSON.stringify({
      game,
      league: name,
      lists: Object.entries(lists).map(([id, l]) => {
        const [endpoint, type] = id.split('/');
        const size = bodies.get(id)?.length ?? 0;
        // Currency speaks for the whole answer: see `behind` below.
        const failed = l !== currency && behind(l) > TOLERATED ? (l.status ?? 503) : undefined;
        return { type, endpoint, size, encoding: size ? 'gzip' : undefined, failed };
      }),
    });
    const tags = Object.values(lists).map((l) => l.tag).join();
    return {
      tag: await digest(manifest + tags),
      pack: () => concat([new TextEncoder().encode(`${manifest}\n`), ...Object.keys(lists).map((id) => bodies.get(id)).filter(Boolean)]),
      behind: waiting ? Math.round((this.now() - currency.until) / SECOND) : Math.round(behind(currency) / SECOND),
      problem: currency.fails ? currency.status : waiting ? this.#holdStatus : undefined,
    };
  }

  // ---- keeping the copies equal ---------------------------------------------------------------

  /** Asks for the next lists whose copy has run out. Returns whether more are left. */
  async #step(league) {
    const { game, name, lists } = league;
    const key = `${game}/${name}`;
    // Currency first: when that fails, nothing else is tried.
    const due = () => (this.#holding() ? [] : Object.keys(lists).filter((id) => lists[id].due <= this.now()));
    const now = due().slice(0, STEP);
    if (!now.length) return false;
    const changed = new Map();
    const work = async () => {
      while (now.length && !this.#holding()) await this.#refresh(league, now.shift(), changed);
    };
    if (now[0] === 'exchange/Currency') await this.#refresh(league, now.shift(), changed);
    await Promise.all(Array.from({ length: PARALLEL }, work));
    // Written together: without its body, a stored tag would make poe.ninja answer "unchanged".
    const entries = [...changed].map(([id, body]) => [`body/${key}/${id}`, body]);
    await Promise.all([
      this.storage.put({ [`lists/${key}`]: lists, ...Object.fromEntries(entries.filter(([, body]) => body)) }),
      this.storage.delete(entries.filter(([, body]) => !body).map(([k]) => k)),
    ]);
    return due().length > 0;
  }

  /** Asks poe.ninja for one list. */
  async #refresh({ game, name, lists, bodies }, id, changed) {
    const list = lists[id];
    const [endpoint, type] = id.split('/');
    const query = `league=${encodeURIComponent(name)}&type=${encodeURIComponent(type)}`;
    const answer = await this.#ask(`/${game}/api/economy/${ENDPOINTS[endpoint]}?${query}`, list.tag);
    const now = this.now();
    list.status = answer.status;
    if (![200, 304, 404].includes(answer.status)) {
      list.fails = (list.fails ?? 0) + 1;
      list.due = now + Math.min(2 ** (list.fails - 1), 30) * MINUTE;
      if (id === 'exchange/Currency') this.#hold(MINUTE, answer.status);
      return;
    }
    list.fails = 0;
    list.until = list.due = now + trusted(answer.headers);
    if (answer.status === 304) return;
    // 404: poe.ninja has no such list for this league (any more).
    const body = answer.status === 200 ? await gzip(answer.body) : null;
    // An answer without a tag gets one that changes with it and that poe.ninja does not know.
    list.tag = answer.headers.get('etag') ?? `untagged-${now}`;
    if (body) bodies.set(id, body);
    else bodies.delete(id);
    changed.set(id, body);
  }

  /** One request to poe.ninja. What goes wrong comes back as a status too (504: no answer). */
  async #ask(path, tag) {
    const headers = { 'User-Agent': this.userAgent, ...(tag && { 'If-None-Match': tag }) };
    try {
      const answer = await this.fetch(ORIGIN + path, { headers, signal: AbortSignal.timeout(10 * SECOND) });
      const body = await answer.arrayBuffer();
      if (answer.status === 429) this.#hold(Math.max(Number(answer.headers.get('retry-after')) || 0, 60) * SECOND, 429);
      return { status: answer.status, headers: answer.headers, body };
    } catch {
      this.#hold(MINUTE, 504);
      return { status: 504, headers: new Headers() };
    }
  }

  #hold(ms, status) {
    this.#holdStatus = status;
    this.#holdUntil = Math.max(this.#holdUntil, this.now() + ms);
  }

  #holding() {
    return this.#holdUntil > this.now();
  }

  // ---- what is kept ---------------------------------------------------------------------------

  /** The copies of a league, with an entry for every list there should be. */
  async #open(game, name, types) {
    const key = `${game}/${name}`;
    if (!this.#leagues.has(key)) {
      const lists = (await this.storage.get(`lists/${key}`)) ?? {};
      const prefix = `body/${key}/`;
      const bodies = new Map([...(await this.storage.list({ prefix }))].map(([k, body]) => [k.slice(prefix.length), body]));
      // Another call may have opened it meanwhile, and begun to change it.
      if (!this.#leagues.has(key)) this.#leagues.set(key, { game, name, lists, bodies, step: null });
    }
    const league = this.#leagues.get(key);
    for (const id of types) league.lists[id] ??= { due: 0 };
    return league;
  }

  async #forget(key) {
    this.#leagues.delete(key);
    const bodies = [...(await this.storage.list({ prefix: `body/${key}/` })).keys()];
    await this.storage.delete([`lists/${key}`, ...bodies]);
  }

  async #keep(key, value) {
    await this.storage.put(key, value);
    return value;
  }

  /** The lists of a game: the known ones and what poe.ninja's documentation names, read once a day. */
  async #types(game) {
    let documented = await this.storage.get('types');
    if ((documented?.due ?? 0) <= this.now() && !this.#holding()) {
      const page = await this.#ask('/docs/api');
      const found = page.status === 200 ? documentedTypes(new TextDecoder().decode(page.body)) : { poe1: [], poe2: [] };
      const read = found.poe1.length && found.poe2.length;
      documented = await this.#keep('types', { ...(read ? found : documented), due: this.now() + (read ? 24 * 60 : 60) * MINUTE });
    }
    return new Set([...KNOWN[game], ...(documented?.[game] ?? [])]);
  }
}

/** For how long an answer is trusted, in milliseconds: less if the cache it is from renews it sooner. */
function trusted(headers) {
  const stated = headers.get('cache-control')?.match(/max-age=(\d+)/);
  const left = stated ? (stated[1] - (Number(headers.get('age')) || 0)) * SECOND : TRUSTED;
  return Math.min(Math.max(left, MINUTE), TRUSTED);
}

function leagueNames(text) {
  try {
    return JSON.parse(text).map((l) => l.id).filter((id) => typeof id === 'string' && id);
  } catch {
    return [];
  }
}

async function gzip(body) {
  const packed = new Response(body).body.pipeThrough(new CompressionStream('gzip'));
  return new Uint8Array(await new Response(packed).arrayBuffer());
}

function concat(parts) {
  const whole = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    whole.set(p, at);
    at += p.length;
  }
  return whole;
}

async function digest(text) {
  const hash = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
  return [...new Uint8Array(hash).slice(0, 12)].map((b) => b.toString(16).padStart(2, '0')).join('');
}
