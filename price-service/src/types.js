// The price lists poe.ninja has: which exist for a game, and on which of its two endpoints.

/** `exchange` lists hold what the currency exchange trades, `stash` lists what stash tabs list. */
export const ENDPOINTS = {
  exchange: 'exchange/current/overview',
  stash: 'stash/current/item/overview',
};

/**
 * The lists known in December 2026, as `endpoint/type`. New ones are added by themselves
 * (see `documentedTypes`); this is what a fresh service starts with, and it names four kinds
 * poe.ninja's documentation leaves out (UniqueIdol, ScourgedMap, Coffin, KalguuranRune).
 */
export const KNOWN = {
  poe1: list({
    exchange: `Currency Fragment DivinationCard Essence Fossil Resonator Oil DeliriumOrb Omen Tattoo
      Scarab Artifact AllflameEmber Runegraft Astrolabe Ducat EnshroudingCrystal Thread DjinnCoin`,
    stash: `UniqueWeapon UniqueArmour UniqueAccessory UniqueFlask UniqueJewel UniqueMap UniqueRelic
      UniqueTincture UniqueIdol ForbiddenJewel ShrineBelt SkillGem Map BlightedMap BlightRavagedMap
      ScourgedMap ValdoMap ClusterJewel Beast Incubator Vial Invitation Memory IncursionTemple Coffin
      Corpse KalguuranRune Wombgift Flask ScryingOrb Viscera`,
  }),
  poe2: list({
    exchange: `Currency Fragments Runes Essences UncutGems Ritual Breach Delirium Abyss Expedition
      Verisium Forgemarks SoulCores Idols LineageSupportGems`,
    stash: `UniqueWeapons UniqueArmours UniqueAccessories UniqueJewels UniqueFlasks UniqueCharms
      UniqueSanctumRelics UniqueTablets PrecursorTablets`,
  }),
};

/** Left out for their size: crafting bases (9 MB, 18 000 lines) and imbued gems (7 MB, 15 000). */
const TOO_LARGE = ['stash/BaseType', 'stash/ImbuedGem'];

function list(byEndpoint) {
  return Object.entries(byEndpoint).flatMap(([endpoint, types]) => types.split(/\s+/).map((t) => `${endpoint}/${t}`));
}

/**
 * The lists poe.ninja's documentation page (https://poe.ninja/docs/api) names for each game.
 * poe.ninja adds kinds of items with most leagues, and they appear there first. Whatever the
 * page turns into, the worst this does is find nothing.
 */
export function documentedTypes(html) {
  const found = { poe1: [], poe2: [] };
  // Each endpoint's address comes first, then a heading, then one table per game.
  let endpoint, listing, game;
  for (const [, path, level, title, value] of html.matchAll(TOKENS)) {
    if (path) {
      endpoint = Object.keys(ENDPOINTS).find((e) => ENDPOINTS[e] === path);
      listing = false;
    } else if (level) {
      const text = title.replace(/<[^>]*>/g, '').trim();
      if (level === '3') listing = text === 'Accepted type values';
      game = { 'PoE 1': 'poe1', 'PoE 2': 'poe2' }[text];
    } else if (endpoint && listing && game) {
      const id = `${endpoint}/${value}`;
      if (!TOO_LARGE.includes(id) && !found[game].includes(id)) found[game].push(id);
    }
  }
  return found;
}

/** What `documentedTypes` looks at: an endpoint's address, a heading, the first cell of a row. */
const TOKENS = /\/api\/economy\/([\w/]+)|<h([34])\b[^>]*>(.*?)<\/h\2>|<td\b[^>]*><code\b[^>]*>(\w+)<\/code><\/td>/gs;
