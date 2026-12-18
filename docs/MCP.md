# Using Sextant from an AI assistant

`sextant mcp` lets an AI assistant use Sextant's own checks through the
[Model Context Protocol](https://modelcontextprotocol.io). The assistant starts Sextant as a
helper program and asks it questions. Sextant answers with what its panels would show, using
your settings and the data it has already downloaded. The overlay doesn't need to be running.

## What it can do

| Tool | What it does |
|---|---|
| `price_check` | Prices item text like **Ctrl+D**: the poe.ninja estimate, and a trade search with the filters Sextant starts with, giving the cheapest asking prices |
| `inspect_item` | Shows modifier tiers, roll ranges and every modifier the base can roll, like **Alt+V** |
| `craft_odds` | Shows what a currency, omen or fossil can add or remove, and the chance of each, like **Craft with** |
| `map_warnings` | Checks a map, waystone or tablet against your map rules and the build's map profile |
| `build_summary` | Reads a Path of Building code, a build link or a saved build: skills, gear, tree stages and stats |
| `passive_plan` | Lists the passives to take next from a character level, and the build's keystones and notables |
| `reference_sheet` | Searches or opens the reference sheets on the **Tools** tab |
| `campaign_step` | Says what the campaign guide does in a zone, and which zone comes next |

Item text must be the English text the game copies with **Ctrl+C**. Use **Ctrl+Alt+C** to
include modifier tiers.

## Setting it up

Most assistants take a JSON entry like this one. Put it in the assistant's MCP settings:

```json
{
  "mcpServers": {
    "sextant": {
      "command": "sextant",
      "args": ["mcp"]
    }
  }
}
```

- **Claude Code:** run `claude mcp add sextant -- sextant mcp`.
- **Claude Desktop:** add the entry above to `claude_desktop_config.json`
  (**Settings → Developer → Edit Config**) and restart the app.
- **Cursor, VS Code and other editors:** add the entry to the editor's MCP settings file,
  such as `.cursor/mcp.json`. Some editors call the top-level key `servers` instead of
  `mcpServers`.

If the assistant can't find `sextant`, give the full path, such as `/usr/bin/sextant`. On
Windows, use the path to `sextant.exe`.

## What it sends and what it doesn't

- **No sign-in.** The MCP server never reads your `POESESSID`. It can't search private
  leagues, and it doesn't offer live searches, stash, sales or anything else that needs your
  account.
- **The same limits as the overlay.** Searches go through the trade site's rate limits like
  Sextant's own price checks. When Sextant has to wait, the tool says for how long and sends
  nothing. Prices come from Sextant's price service, as they do in the overlay.
- **Builds.** A build link is downloaded from its site. Codes and pasted documents are read
  without a request.
- **Usage counts.** If you turned on anonymous usage counts under **Settings → General**,
  the MCP server's requests are added to them, and Sextant sends them with its next daily
  report. If the counts are off, nothing is counted.
- **Output.** The server prints protocol messages only on standard output. Its own messages
  go to standard error, which most assistants show in their MCP log.

Sextant supports protocol revision 2026-07-28 and the earlier revisions that start with
`initialize`, back to 2024-11-05.
