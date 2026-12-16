# Price service

Sextant's prices come from [poe.ninja](https://poe.ninja), which
[asks desktop apps](https://poe.ninja/docs/api) to fetch them through a server of their own
instead of from every player's computer. This is that server: a Cloudflare Worker with one
Durable Object that holds copies of poe.ninja's price lists.

## Staying in step with poe.ninja

- **Each list follows its own clock.** poe.ninja says with every answer how long it holds
  (`max-age` less `age`; five minutes where it names no time). Once that is over, the list is
  asked for again before anyone gets an answer with it. So an answer holds what poe.ninja
  itself would give at that moment.
- **Nobody asks, nothing is fetched.** There is no timer. However many players ask, poe.ninja
  gets one request for a list each time its copy has run out.
- **Unchanged lists cost nothing.** Requests carry the tag of the copy held, and poe.ninja
  answers "not modified".
- **Leagues** are poe.ninja's own list, so a new one works minutes after poe.ninja has it, and
  the copies of one that is over are deleted.
- **New kinds of items** are read from poe.ninja's documentation once a day and added by
  themselves. [`src/types.js`](src/types.js) has the ones known so far.
- **When poe.ninja is down** the last copies are sent, with the time since when that has been so.
  Sextant then shows how old its prices are.

`node compare.js <address> poe1` checks all of it: it downloads a league from the service and from
poe.ninja and compares every list byte by byte.

## Addresses

| Address | Answer |
|---|---|
| `/v1/{poe1\|poe2}/leagues` | poe.ninja's league list, unchanged |
| `/v1/{poe1\|poe2}/prices?league={id}` | all price lists of the league in one answer |

The second one starts with a line of JSON, ended by a line feed:

```json
{"game":"poe1","league":"Covens","lists":[
  {"type":"Currency","endpoint":"exchange","size":11520,"encoding":"gzip"},
  {"type":"Coffin","endpoint":"stash","size":0}]}
```

(on one line in reality). The lists follow without anything between them, each `size` bytes long.
Unpacked as `encoding` says, they are exactly what poe.ninja sent. `endpoint` is the
[poe.ninja endpoint](https://poe.ninja/docs/api) a list comes from. A list that could not be
renewed for over an hour has `failed` with poe.ninja's status; what is sent is then the last copy.

| Header | Meaning |
|---|---|
| `ETag` | changes when any list does; send it as `If-None-Match` to get a 304 while nothing is new |
| `X-Prices-Behind` | for how many seconds poe.ninja could not be asked; 0 when all is well |
| `X-Prices-Problem` | why not |

Errors are `{"error": "…"}`: 404 for a league poe.ninja does not have, 502 when poe.ninja does not
answer and there is no copy, 503 when the service itself fails.

The service keeps no record of who asks for what.

## Working on it

```sh
npm install
npm test
npm run dev        # on this computer, at http://localhost:8787
SEXTANT_PRICE_SERVICE=http://localhost:8787 cargo run -p sextant
```

It runs at `https://prices.sextant.crowquill.dev`, set in [`wrangler.jsonc`](wrangler.jsonc) and as
`PRICE_SERVICE` in [`crates/sextant-net/src/ninja.rs`](../crates/sextant-net/src/ninja.rs).
`npx wrangler login` and `npm run deploy` publish a new version; installed copies of Sextant get it
at once. `npx wrangler tail` shows what it is doing.

Change the format only by adding to it: installed copies of Sextant go on reading `/v1`. A change
they cannot read needs `/v2` beside it.

Cloudflare's [free plan](https://developers.cloudflare.com/workers/platform/limits/) allows
100,000 requests a day. Sextant asks every 15 minutes while it runs, so that is about 6,000 players
who each have it open for four hours. Beyond it, requests fail until midnight UTC and Sextant keeps
the prices it has; the paid plan raises the limit.
