# Merchant history fixtures

These files are **written by hand**. They are not captured from a real account: the
history endpoint (`GET /api/trade2/history/{league}`) needs a logged-in session and
none was available.

- `history_poe2_page1.json`, `history_poe2_page2.json`: two polls of the same league in the
  shape the endpoint is believed to answer: `{ "result": [ { "time", "item_id", "price":
  { "amount", "currency" }, "item": {…} | null } ] }`. The second poll overlaps the first,
  adds one sale and carries the item that was `null` in the first.
- `history_legacy_shapes.json`: the alternative spellings another client is known to
  tolerate (`entries`, `listedAt`, `date`, `data.item`, root-level `amount`/`currency`),
  plus junk entries.

Known from reading a third-party client: the top-level `result` list and the entry fields
`time`, `item_id`, `price.amount`, `price.currency`, `item` (possibly `null`).

Guesses: the format of `time` (ISO 8601 text in most entries here, Unix seconds in one),
the fields inside `item` (copied from the public trade API's item objects), the item's
`note`, and both `buyer` forms, which no known client reads. Item ids, names and icon
URLs are invented.

## Added 7 December 2026

- `history_poe1_page1.json`: a Path of Exile 1 history page. The entry wrapper (`time`,
  `item_id`, `price`) is hand-written as above; the three `item` objects are **real**,
  copied unchanged from recorded trade fetches (`../net/poe1_fetch_crafted.json`,
  `../net/poe1_fetch_cluster.json`), so modifiers, sockets, properties and requirements
  have the shape the site really sends for items. One entry has `item: null`; two use
  currencies poe.ninja has no rate for.

Where the shape comes from, by file (XileHUD, commit `179c514`):

- `src/main/network/poeSession.ts`: the URL `/api/{trade|trade2}/history/{league}`, the
  request headers (`Accept`, `Referer`, `X-Requested-With`), `410` for an ended league,
  and `isAuthenticatedProbe`, which uses this endpoint as the session check.
- `src/renderer/overlay/history/historyFetch.ts`, `historyData.ts`: the entry fields
  (`time`/`listedAt`/`date`, `item_id`/`itemId`/`item.id`, `price{amount,currency}` or
  root `amount`/`currency`, `item`/`data.item`, `note`/`price.raw`, `result`/`entries`).

Still unverified against a real account: everything in "Guesses" above, whether the
PoE1 endpoint answers in the same shape as the PoE2 one, whether `410` is sent before
or after the session is checked, and the rate-limit policy.
