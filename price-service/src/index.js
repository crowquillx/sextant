// The web side: two addresses, answered from one Durable Object that holds all copies.
//
//   GET /v1/{poe1|poe2}/leagues               poe.ninja's list of leagues
//   GET /v1/{poe1|poe2}/prices?league={id}    every price list of a league in one answer
//
// See README.md for the format.

import { DurableObject } from 'cloudflare:workers';
import { Prices as Copies } from './prices.js';

const ABOUT = 'Prices for Sextant (https://github.com/crowquillx/sextant), from poe.ninja.\n';

export default {
  async fetch(request, env) {
    if (request.method !== 'GET') return problem(405, 'only GET is answered here');
    const { pathname } = new URL(request.url);
    if (pathname === '/') return new Response(ABOUT);
    if (!/^\/v1\/poe[12]\/(leagues|prices)$/.test(pathname)) return problem(404, 'no such address');
    try {
      // One object for everything: it then counts as one, however many leagues are played.
      const prices = env.PRICES.getByName('prices');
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

export class Prices extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.copies = new Copies({ storage: ctx.storage, userAgent: env.USER_AGENT, fetch: (url, init) => fetch(url, init) });
  }

  async fetch(request) {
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
