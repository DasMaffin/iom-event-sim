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

**Snowfall and snowballs.** The snowfall runs in the same ticks as the fight. The first flake
comes after 3 s, then one every 12–20 s (Flurry shortens that), with at most 10 falling at once.
Snowflake Auto Catch decides which flakes get caught. With Snowball bought, every 10th catch
throws a snowball at the start of the next tick. It rolls 8 cells/s along the path and hits
each enemy it reaches once for (attack − armor) × 2. It can't miss or crit. Blizzard adds 10
flakes on 0.5% of catches. The **Tap all flakes** switch (off by default) assumes you tap every
flake auto catch misses. The snowfall starts fresh with each run. The snowfall area's height
depends on the device's screen; the sim assumes 1000 px. That only shifts when a flake is
caught by a few seconds, not how many are caught.

There's no game-speed upgrade in this event: fights always tick at 1/60 s, and Corrupted
only plays them faster in real time. Game time includes the short wait after each wave.

**Speed.** Between events (an attack, a regen point, reaching a cell, the timeout) a tick only
moves timers, so the simulator jumps from event to event. It finds each event's tick by
repeating the exact float steps once and caching them, so nothing is approximated. A test
checks that every report matches a tick-by-tick run exactly.

**Many runs.** `Sim.run_many` runs a batch of seeds and returns plain numbers per run (wave,
waves cleared, kills, coins, seconds). `web/pool.js` starts one Web Worker per CPU core
(`web/sim-worker.js`) and hands out batches of 100 runs from a shared queue. If workers can't
start, it falls back to the main thread.

**GPU.** Where WebGPU is available, `web/gpu.js` runs batches on the GPU next to the CPU
workers. It's the same event-to-event fight as a WGSL compute shader, one GPU thread per run.
Attack, walk and snowball timing come from tables computed in 64-bit exactly as on the CPU.
Health, damage and other amounts are 32-bit, and the GPU has its own random numbers (no
64-bit integers there). Each block of seeds runs every build on one device, so comparisons
stay paired. GPU blocks are sized to take about 150 ms, so a slow GPU can't hold up the end.
If the GPU fails, the CPU takes over. Checked against the CPU: with 200,000 runs per build,
the averages agree within noise. A single **Run simulation** always uses the exact CPU path.

**Skill tree picker** (Training tab → **Find best next level**). Simulates one more level of
every node you can level now, against your current setup, on the same seeds. Ranks them by
waves gained per 1,000 coins, where the cost is `round(baseCost × costGrowth ^ level)`
(training_get_cost; training is paid in coins). **+1** takes that level.

**Fork notes.** The two forks carry a note on the recommended pick, from 100,000 runs per setup
with every other upgrade maxed. Executioner beats Berserker by about half a wave (Berserker adds
nothing there: attack time is already at its 0.4 s minimum). On the left, Juggernaut is only
3.5 waves ahead at endgame, so Golden Touch is recommended for its 20% coins on the way there.
The numbers are in `FORK_PICKS` in `web/app.js`; redo them for a new event.

**Boon picker** (Training tab → **Compare boons**, or Open boon picker in the Boons header). Choose the three boons a boss offers.
Each candidate is your setup with that boon one level higher. Every build runs on the same seeds,
so each candidate is compared run by run against the same luck. The card shows the average
change in waves with a 95% range, and the change in coins. If the range is wider than the
change, the card says there's no clear difference at that many runs.

**Deploys** stamp every file link with the commit (`?v=`), so a browser never mixes a cached
old `.wasm` with new JS.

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
