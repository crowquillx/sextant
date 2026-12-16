# Price service

Sextant's prices come from [poe.ninja](https://poe.ninja), which
[asks desktop apps](https://poe.ninja/docs/api) to fetch them through a server of their own
instead of from every player's computer. This is that server: a Cloudflare Worker with one
Durable Object that holds copies of poe.ninja's price lists.

## Staying in step with poe.ninja

- **No list is sent out unchecked for more than five minutes.** When someone asks for a league,
  poe.ninja is first asked whether it has anything newer, unless that was done in the last five
  minutes, the time its documentation names. Its caches state up to 30 minutes, but they run out
  at different times, so one of them can have new prices long before another does.
- **Nobody asks, nothing is fetched.** There is no timer. However many players ask, poe.ninja
  gets at most one request for a list in five minutes.
- **Unchanged lists cost nothing.** Requests carry the tag of the copy held, and poe.ninja
  answers "not modified".
- **Leagues** are poe.ninja's own list, so a new one works minutes after poe.ninja has it, and
  the copies of one that is over are deleted.
- **New kinds of items** are read from poe.ninja's documentation once a day and added by
  themselves. [`src/types.js`](src/types.js) has the ones known so far.
- **When poe.ninja is down** the last copies are sent, with the time since when that has been so.
  Sextant then shows how old its prices are.

`node compare.js <address> poe1` checks all of it: it downloads a league from the service and from
poe.ninja and compares every list byte by byte. A list that poe.ninja renewed in the last five
minutes may differ, and no longer does on the next run.

## Addresses

| Address | Answer |
|---|---|
| `/v1/{poe1\|poe2}/leagues` | poe.ninja's league list, unchanged |
| `/v1/{poe1\|poe2}/prices?league={id}` | all price lists of the league in one answer |
| `/v1/counts` | nothing; takes a day's anonymous report by `POST` ([What it counts](#what-it-counts)) |
| `/numbers?key={key}` | a page with the totals, for whoever runs the service |

The prices start with a line of JSON, ended by a line feed:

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

## What it counts

Totals per day (UTC), in one row of storage each. Rows are deleted after 760 days, about 25 months.
[`src/counts.js`](src/counts.js) does it, and [`src/page.js`](src/page.js) shows the totals.

| From | Totals |
|---|---|
| Requests for leagues and prices, and reports | how often the Durable Object was called, which is what nears Cloudflare's daily limit first |
| Price requests of Sextant | how many there were for each game, and in each quarter of an hour. An open copy asks once in that time, so this is about how many were open at once |
| The service itself | requests to poe.ninja: something new, nothing new, failed |
| Players who share their counts | reports by day, how many were a player's first of the week and of the month, and requests to each site |

A report is what `Report` in
[`crates/sextant-net/src/usage.rs`](../crates/sextant-net/src/usage.rs) makes:

```json
{"week":false,"month":false,"sites":{"www.pathofexile.com":112,"web.poecdn.com":9}}
```

`week` and `month` say whether it is the first one of the week or month. Sextant works that out, so
there is no ID to recognise a player by. The first report ever has no `sites`, as it doesn't cover a
whole day. Anything that isn't a report in exactly this form is refused.

The service keeps no record of who asks for what. It never looks at the sender's IP address, and
Cloudflare's request logs are off for it. Anyone can send a made-up report or call itself Sextant,
so the totals are estimates.

`/numbers` only exists once a key is set, and answers 404 without the right one:

```sh
npx wrangler secret put NUMBERS_KEY
```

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
