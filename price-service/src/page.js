// The numbers page: what counts.js has summed up, for whoever has the key.

/** Cloudflare's free plan answers this many requests a day. */
const LIMIT = 100_000;
const SHOWN_DAYS = 30;

const number = (n) => n.toLocaleString('en-US', { maximumFractionDigits: n && n < 10 ? 1 : 0 });
const share = (n) => {
  const percent = (100 * n) / LIMIT;
  return percent && percent < 0.1 ? 'under 0.1%' : `${percent.toFixed(percent < 10 ? 1 : 0)}%`;
};
const day = (date) => new Date(`${date}T00:00Z`).toLocaleDateString('en-US', { month: 'short', day: 'numeric', timeZone: 'UTC' });

const tile = (label, value, note) => `<div class="tile"><div class="label">${label}</div><div class="value">${value}</div><div class="note">${note}</div></div>`;

/** One column per day, the oldest on the left. */
function columns(title, note, days, of, unit) {
  const most = Math.max(...days.map(of), 1);
  const bars = [...days].reverse().map((d) => {
    const said = `${day(d.date)}: ${number(of(d))} ${unit}`;
    const height = of(d) ? Math.max((100 * of(d)) / most, 1.5) : 0;
    return `<div class="slot" tabindex="0" role="img" aria-label="${said}" data-tip="${said}"><div class="bar" style="height:${height.toFixed(1)}%"></div></div>`;
  });
  return `<figure><figcaption><b>${title}</b><span>${note}</span></figcaption>
<div class="plot"><div class="top">${number(most)}</div>${bars.join('')}</div>
<div class="axis"><span>${day(days.at(-1).date)}</span><span>today</span></div></figure>`;
}

function table(head, rows) {
  return `<div class="scroll"><table><thead><tr>${head.map((h) => `<th>${h}</th>`).join('')}</tr></thead>
<tbody>${rows.map((r) => `<tr>${r.map((c) => `<td>${c}</td>`).join('')}</tr>`).join('\n')}</tbody></table></div>`;
}

export function page({ perDay, openNow, people, sampled, sites }) {
  const days = perDay.slice(0, SHOWN_DAYS);
  const today = days[0];
  const shared = days.some((d) => d.people);
  return `<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="robots" content="noindex">
<title>Sextant in numbers</title><style>${STYLE}</style></head><body><main>
<h1>Sextant in numbers</h1>
<p>Days are UTC. All of it is sums: the service does not know who asked.</p>
<section class="tiles">
${tile('Copies open now', number(openNow), 'in the last full quarter of an hour')}
${tile('Most at once today', number(today.peak), `${number(today.hours)} hours of use in all`)}
${tile('Cloudflare requests today', number(today.calls), `${share(today.calls)} of the ${number(LIMIT)} free ones`)}
${tile('Requests to poe.ninja today', number(today.asked), `${number(today.fresh)} brought something new, ${number(today.failed)} failed`)}
</section>
${columns('Most copies open at once', 'An open copy asks for prices every 15 minutes, so this is an estimate.', days, (d) => d.peak, 'at once')}
${columns('Cloudflare requests a day', `The free plan ends at ${number(LIMIT)}.`, days, (d) => d.calls, 'requests')}
${columns('Requests to poe.ninja a day', 'Hardly depends on how many people play: one per list in five minutes at most.', days, (d) => d.asked, 'requests')}
<h2>Day by day</h2>
${table(
  ['Day', 'Most at once', 'Hours of use', 'Prices PoE 1', 'Prices PoE 2', 'Cloudflare requests', 'Of the free ones', 'To poe.ninja', 'With news', 'Failed'],
  days.map((d) => [day(d.date), number(d.peak), number(d.hours), number(d.poe1), number(d.poe2), number(d.calls), share(d.calls), number(d.asked), number(d.fresh), number(d.failed)]),
)}
<h2>From players who share their counts</h2>
<p>Off unless a player turns it on, so these are fewer people than use Sextant.</p>
${
  shared
    ? `<section class="tiles">${tile('Today', number(people.day), 'sent a report')}${tile('This week', number(people.week), 'since Monday')}${tile('This month', number(people.month), 'since the 1st')}</section>`
    : '<p class="none">Nobody has sent a report yet.</p>'
}
${sites.length ? table(['Site', 'Requests per person and day', 'Requests in 30 days'], sites.map((s) => [s.site, number(s.each), number(s.requests)])) + `<p>From ${number(sampled)} daily ${sampled === 1 ? 'report' : 'reports'} in 30 days.</p>` : ''}
</main></body></html>`;
}

const STYLE = `
:root{color-scheme:light;--plane:#f9f9f9;--surface:#fff;--ink:#191919;--soft:#666;--line:#e7e7e7;--base:#c2c2c2;--series:#257de0}
@media (prefers-color-scheme:dark){:root{color-scheme:dark;--plane:#0b0b0b;--surface:#191919;--ink:#efefef;--soft:#9c9c9c;--line:#303030;--base:#474747;--series:#338ced}}
*{box-sizing:border-box}body{margin:0;background:var(--plane);color:var(--ink);font:15px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif}
main{max-width:1060px;margin:0 auto;padding:32px 16px 64px}h1{font-size:24px;margin:0}h2{font-size:17px;margin:40px 0 4px}p{margin:4px 0 16px;color:var(--soft)}
.tiles{display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:12px;margin:20px 0}
.tile,figure,.scroll{background:var(--surface);border:1px solid var(--line);border-radius:10px}
.tile{padding:14px 16px}.label,.note{color:var(--soft);font-size:13px}.value{font-size:30px;font-weight:600;line-height:1.25}
figure{margin:12px 0;padding:14px 16px 10px}figcaption{display:flex;flex-wrap:wrap;gap:2px 10px;align-items:baseline;margin-bottom:22px}figcaption span{color:var(--soft);font-size:13px}
.plot{position:relative;display:flex;height:120px;border-top:1px solid var(--line);border-bottom:1px solid var(--base)}
.top{position:absolute;right:0;bottom:calc(100% + 1px);font-size:12px;color:var(--soft);font-variant-numeric:tabular-nums;pointer-events:none}
.slot{position:relative;flex:1;display:flex;align-items:flex-end;justify-content:center;outline:0}
.bar{width:calc(100% - 4px);max-width:24px;background:var(--series);border-radius:4px 4px 0 0}
.slot:hover,.slot:focus-visible{background:var(--line)}
.slot:hover::after,.slot:focus-visible::after{content:attr(data-tip);position:absolute;bottom:calc(100% + 6px);left:50%;transform:translateX(-50%);z-index:1;white-space:nowrap;padding:4px 8px;border-radius:6px;background:var(--ink);color:var(--surface);font-size:12px}
.slot:nth-child(-n+5)::after{left:0!important;transform:none!important}.slot:nth-last-child(-n+4)::after{left:auto!important;right:0;transform:none!important}
.axis{display:flex;justify-content:space-between;color:var(--soft);font-size:12px;padding-top:4px}
.scroll{overflow-x:auto;margin:12px 0}table{border-collapse:collapse;width:100%;font-size:13px;font-variant-numeric:tabular-nums}
th,td{padding:7px 12px;text-align:right;white-space:nowrap}th{color:var(--soft);font-weight:500}th:first-child,td:first-child{text-align:left}tbody tr{border-top:1px solid var(--line)}
`;
