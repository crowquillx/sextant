# Item text fixtures

Clipboard texts as produced by the game (Ctrl+C and the advanced Ctrl+Alt+C format).

* Files without a `synthetic_` prefix are real item texts, taken from the public test suite of the
  open-source Sidekick project (https://github.com/Sidekick-Poe/Sidekick, MIT licence), where they
  are embedded as string literals. Only the item texts were taken; no code.
* Files starting with `synthetic_` were written by hand from knowledge of the format, to cover cases
  the real samples lack (eldritch implicits, synthesised items, bench crafts and veiled modifiers in the
  advanced format). Treat them as plausible rather than authoritative.
