# shadergen

A mod that makes Super Smash Bros. Ultimate play by itself on Ryujinx, so the
emulator's shader cache fills up while you do something else. A fuller cache
means less stutter when you play for real.

Start the game and walk away. It plays 8-CPU Smash matches in a loop, with a
different set of fighters and stages every match, until you close it.

**Works with game version 13.0.3 only.** On any other version it does nothing.

> **Disclaimer:** this project is vibecoded: the code was written by an AI.
> It is used by a human and should be mostly functional, but expect rough
> edges, and back up your save before trying it.

## What it does

1. Goes from the title screen to Smash, with the ruleset you used last.
2. Turns all 8 slots into CPUs.
3. Starts a 2-minute match with the next 8 fighters and the next 2 stages
   (the second one through stage morph).
4. Skips the results and starts over.

It goes through all 84 fighters, even the ones your save has not unlocked, and
all 116 stages. One full round of stages is 58 matches. Progress is saved, so
it carries on where it stopped the next time you start the game.

## Install

Copy these three files into Ryujinx's mod folder for the game:

```
<Ryujinx data>/mods/contents/01006a800016e000/shadergen/
├── exefs/subsdk9                             from the Skyline release
├── exefs/main.npdm                           from the Skyline release
└── romfs/skyline/plugins/libshadergen.nro    built from this repo
```

- `<Ryujinx data>` is `~/Library/Application Support/Ryujinx` on macOS
  (File → Open Ryujinx Folder).
- Skyline: <https://github.com/skyline-dev/skyline/releases>

## Ryujinx settings for the fastest generation

A shader is cached the first time the game draws with it, so the goal is
simply to get through as many matches per hour as possible.

| Setting | Where | Value | Why |
| --- | --- | --- | --- |
| Shader cache | Settings → Graphics | On | Without it nothing is kept |
| VSync | Settings → Graphics, or the status bar | Unbounded | Removes the 60 fps cap |
| Turbo multiplier | Settings → System | 400 % | Lets the game clock run up to 4× faster; turn turbo on with its hotkey (Settings → Input → Keyboard Hotkeys) once the game is running |
| Docked mode | Settings → System, or the status bar | The mode you play in | So the cache matches what you will play |
| Resolution scale | Settings → Graphics | Native (1×) | Higher only slows the run down; it adds no shaders |
| Graphics backend | Settings → Graphics | The one you play with | Each backend has its own cache |
| PPTC | Settings → System | On | Faster boot on the next runs |
| Stub logs | Settings → Logging | Off | The game produces a lot of them |

In the game, use a ruleset with **stage morph on** (any interval): each match
then shows two stages instead of one. The mod sets the switch to halfway
through the match. Items and Final Smash meter on draw more effects.

Leave the window visible. The first time through the stage list is the slow
one, because every new shader has to be compiled; later rounds run faster.

## Playing normally again

While the mod is on, the game ignores you and plays by itself.

Right-click the game in Ryujinx → **Manage Mods** → untick `shadergen`.
Tick it again when you want to generate more shaders.

## Settings (optional)

Files in `<Ryujinx data>/sdcard/shadergen/`:

| File | What it does |
| --- | --- |
| `config.txt` | `players=8` (2 to 8) and `time_minutes=2` (0 keeps your ruleset's time), one per line |
| `fighters.txt` | Only use these fighters. Names as in [src/tables.rs](src/tables.rs), separated by spaces or new lines |
| `progress.txt` | Where it is in the lists. Delete it to start from the beginning |
| `manual` | An empty file with this name pauses the mod without removing it |
| `log.txt` | What was played in each match |

## Build

```
cargo install cargo-skyline
cargo skyline build --release
```

The plugin is then at `target/aarch64-skyline-switch/release/libshadergen.nro`.

## Good to know

- Matches count in your save's statistics, and the game may offer challenger
  fights as it normally does after playing.
- Only the main Smash mode is covered. Menus, other modes and alternate
  costumes are not.
- How it works, and what it took to find out, is in [NOTES.md](NOTES.md).

## License

[MIT](LICENSE)
