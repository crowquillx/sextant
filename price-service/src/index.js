// The web side, answered from one Durable Object that holds all copies.
//
//   GET  /v1/{poe1|poe2}/leagues               poe.ninja's list of leagues
//   GET  /v1/{poe1|poe2}/prices?league={id}    every price list of a league in one answer
//   POST /v1/counts                            a player's daily report, if they turned it on
//   GET  /numbers?key={key}                    how much the service is used
//
// See README.md for the formats.

import { DurableObject } from 'cloudflare:workers';
import { Counts, summary } from './counts.js';
import { page } from './page.js';
import { Prices as Copies } from './prices.js';

const ABOUT = 'Prices for Sextant (https://github.com/crowquillx/sextant), from poe.ninja.\n';

export default {
  async fetch(request, env) {
    const { pathname, searchParams } = new URL(request.url);
    // One object for everything: it then counts as one, however many leagues are played.
    const prices = env.PRICES.getByName('prices');
    if (pathname === '/v1/counts') return report(request, prices);
    if (request.method !== 'GET') return problem(405, 'only GET is answered here');
    if (pathname === '/') return new Response(ABOUT);
    if (pathname === '/numbers' && (await isKey(searchParams.get('key'), env.NUMBERS_KEY))) return numbers(prices);
    if (!/^\/v1\/poe[12]\/(leagues|prices)$/.test(pathname)) return problem(404, 'no such address');
    try {
      // Each call asks poe.ninja for some of the lists that are due (`STEP` in prices.js).
      for (let call = 0; call < 10; call++) {
        const answer = await prices.fetch(request);
        if (answer.status !== 202) return answer;
      }
    } catch (e) {
      console.error(e);
    }
    return problem(503, 'the price service is out of order', { 'Retry-After': '60' });
  },
};

async function report(request, prices) {
  if (request.method !== 'POST') return problem(405, 'only POST is answered here');
  const length = request.headers.get('Content-Length');
  if (!length || Number(length) > 2000) return problem(413, 'too long for a report');
  return (await prices.report(await request.text())) ? new Response(null, { status: 204 }) : problem(400, 'this is no report');
}

async function numbers(prices) {
  const headers = {
    'Content-Type': 'text/html; charset=utf-8',
    'Cache-Control': 'no-store',
    'Referrer-Policy': 'no-referrer',
    'Content-Security-Policy': "default-src 'none'; style-src 'unsafe-inline'",
  };
  return new Response(page(await prices.numbers()), { headers });
}

/** Compared as hashes, so that the time it takes says nothing about the key. */
async function isKey(given, key) {
  if (!given || !key) return false;
  const [a, b] = await Promise.all([given, key].map((k) => crypto.subtle.digest('SHA-256', new TextEncoder().encode(k))));
  return crypto.subtle.timingSafeEqual(a, b);
}

export class Prices extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.counts = new Counts({ storage: ctx.storage });
    const ask = async (url, init) => {
      const answer = await fetch(url, init).catch((e) => {
        this.counts.add('ninja/failed');
        throw e;
      });
      this.counts.add(answer.status === 304 ? 'ninja/same' : answer.ok ? 'ninja/new' : 'ninja/failed');
      return answer;
    };
    this.copies = new Copies({ storage: ctx.storage, userAgent: env.USER_AGENT, fetch: ask });
  }

  report(text) {
    this.counts.add('calls');
    return this.counts.addReport(text);
  }

  async numbers() {
    return summary(await this.counts.days(62), Date.now());
  }

  async fetch(request) {
    this.counts.add('calls');
    const answer = await this.answer(request);
    const [, , game, what] = new URL(request.url).pathname.split('/');
    // Only Sextant itself tells how many copies are open: not a browser, and not compare.js.
    if (what === 'prices' && ![202, 404].includes(answer.status) && request.headers.get('User-Agent')?.startsWith('sextant-overlay/')) this.counts.addOpen(game);
    return answer;
  }

  async answer(request) {
    const url = new URL(request.url);
    const [, , game, what] = url.pathname.split('/');
    const leagues = await this.copies.leagues(game);
    if (leagues.failed) return unavailable(leagues.failed);
    if (what === 'leagues') return new Response(leagues.text, { headers: { 'Content-Type': 'application/json' } });

    const name = url.searchParams.get('league');
    if (!leagues.names.includes(name)) return problem(404, `poe.ninja has no league called ${JSON.stringify(name)}`);
    const prices = await this.copies.league(game, name);
    if (prices.more) return new Response(null, { status: 202 });
    if (prices.failed) return unavailable(prices.failed);
    const headers = { ETag: `"${prices.tag}"`, 'Cache-Control': 'no-cache', 'X-Prices-Behind': String(prices.behind) };
    if (prices.problem) headers['X-Prices-Problem'] = describe(prices.problem);
    // A tag comes back marked as weak (`W/`) when something on the way packed the answer.
    if (request.headers.get('If-None-Match')?.replace(/^W\//, '') === headers.ETag) return new Response(null, { status: 304, headers });
    return new Response(prices.pack(), { headers: { ...headers, 'Content-Type': 'application/octet-stream' } });
  }
}

function unavailable(status) {
  return problem(502, describe(status), { 'Retry-After': '60' });
}

function describe(status) {
  return status === 504 ? 'poe.ninja does not answer' : `poe.ninja answers with HTTP ${status}`;
}

function problem(status, error, headers) {
  return Response.json({ error }, { status, headers });
}
