// Is the service in step with poe.ninja? Downloads a league from both and compares every list.
//
//   node compare.js http://localhost:8787 poe1 [league]
//
// Asks poe.ninja for each list once, so run it by hand and not on a timer.

import { gunzipSync } from 'node:zlib';
import { ENDPOINTS } from './src/types.js';

const [service, game = 'poe1', wanted] = process.argv.slice(2);
const headers = { 'User-Agent': 'price-comparison/1' };
const get = async (url) => {
  const answer = await fetch(url, { headers });
  if (!answer.ok && answer.status !== 404) throw new Error(`${url}: HTTP ${answer.status}`);
  return { status: answer.status, headers: answer.headers, body: Buffer.from(await answer.arrayBuffer()) };
};

const league = wanted ?? JSON.parse((await get(`${service}/v1/${game}/leagues`)).body)[0].id;
const name = encodeURIComponent(league);
const pack = await get(`${service}/v1/${game}/prices?league=${name}`);
if (pack.status !== 200) throw new Error(String(pack.body));
const start = pack.body.indexOf('\n') + 1;
const { lists } = JSON.parse(pack.body.subarray(0, start));
console.log(`${game} ${league}: ${lists.length} lists, ${pack.body.length} bytes, behind ${pack.headers.get('x-prices-behind')} s`);

let at = start;
let lines = 0;
const different = [];
for (const { type, endpoint, size, encoding, failed } of lists) {
  const packed = pack.body.subarray(at, (at += size));
  const ours = encoding === 'gzip' ? gunzipSync(packed) : packed;
  const theirs = await get(`https://poe.ninja/${game}/api/economy/${ENDPOINTS[endpoint]}?league=${name}&type=${type}`);
  if (size) lines += JSON.parse(ours).lines.length;
  if (!ours.equals(theirs.status === 200 ? theirs.body : Buffer.alloc(0)) || failed) different.push(`${type}${failed ? ` (HTTP ${failed})` : ''}`);
  await new Promise((done) => setTimeout(done, 150));
}
if (at !== pack.body.length) different.push('the length of the answer');
console.log(different.length ? `different: ${different.join(', ')}` : `all equal, ${lines} prices`);
process.exitCode = different.length ? 1 : 0;
