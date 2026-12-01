# IOM Event Simulator

A fan-made simulator for the bi-monthly event in **Idle Obelisk Miner**. It's a static web page
hosted on GitHub Pages. You set up your player's event upgrades there, and the setup is saved
in your browser (`localStorage`). Nothing is uploaded. The simulation is written in Rust,
compiled to WebAssembly, and runs on your own PC inside the browser.

## Layout

| Path | What |
| --- | --- |
| `web/` | The page (plain HTML/CSS/JS, no build step) |
| `web/data/event.json` | Event data extracted from the game (generated) |
| `web/img/icons/` | In-game icons (generated) |
| `sim/` | Rust simulator crate, built to `web/pkg/` with wasm-pack |
| `tools/extract/` | Pulls event data and icons out of the game's `.xapk` |
| `.github/workflows/pages.yml` | Tests and builds the simulator, deploys `web/` to Pages |

## Updating for a new game version

The event changes every two months. Put the new `.xapk` in the repo root (it's git-ignored), then:

```
python tools/extract/extract.py
```

Needs Python 3.11+ with `pip install capstone pyelftools pillow`, and Node.js (decodes textures).
The first run maps the game's string constants and takes a few minutes. After that it's cached in `_extract/`.

The extractor stops without writing anything if a value can't be resolved. That usually means
the update changed the code's shape and the extractor needs a look.

### How the extraction works

The game is GameMaker, compiled with YYC: the GML is turned into native ARM64 code in
`libyoyo.so`, so there is no bytecode to decompile. Instead:

- Every struct literal in GML is compiled into its own constructor function. `tools/extract/yyc.py`
  disassembles those constructors and follows each value into the field slot it's stored in.
  The values are inline doubles, string constants (filled by static initialisers, which we scan),
  `gs_const*` values, or arguments passed from the parent function.
- Nested data (the Training tree: nodes holding effect lists and parent lists) is built by the
  parent function through runtime calls (`NewGMLArray`, `NewGMLObject`, constant arrays).
  `YYC.eval_builder` replays those calls over a model of the function's stack.
- Effect text ("+4 Max Health", "x1.05 Coin Income") is formatted the way `event_describe_bonus`
  does it. The extractor checks that every label and stat key it uses is still in that function.
- The new event lives in the `sfEventNew` script file. The old event's code (`funEvent*`,
  `controllerEvent`) is still in the binary and is ignored.
- Icons come from `game.droid`'s texture pages (bz2-compressed QOI, GameMaker's variant)
  and are cut out with the sprite frame rectangles.

### Reading game logic

The fight isn't data, it's code. To read it, two helpers turn compiled functions into text in `_extract/`:

- `python tools/extract/annotate.py <function>`: disassembly with field names, constants and calls named
- `python tools/extract/pseudo.py <function>`: rough pseudo-code (field reads/writes, arithmetic, calls,
  branches). It follows values linearly, so check surprises against the annotated disassembly.

The fight data (enemy types, wave scaling, enrage) comes from struct literals. The extractor also
checks that each number the simulator takes from code (base player stats, tick length, path size,
enemies per wave, ...) is still in the function it came from.

## The simulation

`sim/src/lib.rs` replays one run the way the game plays it: 1/60 s ticks, a random path per wave,
three enemies placed along it (the last one is the Snow King every 5th wave), enrage after 20 s
on one enemy, a 300 s limit per wave, health carried from wave to wave. It runs until the player
dies. Each rule in the file names the game function it was read from. The page adds up the stat
bonuses from your setup (as `event_get_bonuses` does) and passes them in.

Not simulated yet: snowballs and blizzards.

## Running locally

Serve `web/` with any static server, e.g. `python -m http.server -d web`. To build the simulator:

```
wasm-pack build sim --release --target web --out-dir ../web/pkg --no-typescript
```

Without a build, the page still works for editing the setup and says the simulator isn't built.

## Hosting

In the GitHub repo settings, set **Pages → Build and deployment → Source** to **GitHub Actions**.
Every push to `main` then deploys.

Game data and art belong to the game's developers.
