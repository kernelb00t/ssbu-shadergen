# Notes

What was learned while building this, for whoever touches it next. Everything
here was observed on SSBU 13.0.3 running in Ryujinx 1.4.0 (Ryubing) on macOS,
Apple Silicon. Offsets are from the start of the game's `main` module.

## Setup that works

- Skyline (`exefs/subsdk9` + `exefs/main.npdm`) loads as a normal Ryujinx mod,
  and Rust plugins built with `cargo-skyline` run fine, on macOS too.
- The plugin's `sd:/` is Ryujinx's `sdcard/` folder, so a plugin and a script
  on the host can talk through files. That is how all the exploring was done.
- Screenshots of the emulator window were not available, so the plugin reads
  the game's UI instead (see "Reading the screen").

## Injecting input

Hook the `nn::hid::GetNpadState(s)` functions (by symbol, all controller
styles) and overwrite the state returned for controller 0. The game polls
several times per frame and the rate varies a lot (23 to 100+ polls per second
depending on emulator speed), so:

- never time anything in polls expecting frames;
- move the character-select hand in a closed loop (read its position, push the
  stick, repeat), not with a fixed number of ticks.

## Knowing where the game is

One function is called for every scene change: **`main+0x37266d0`**
(x1 = name struct, the string is at +8). Its position moved by +0x9B0 from
13.0.2. The plugin checks the first 16 bytes before hooking and disables
itself if they differ.

Scenes seen on the way to a match and back:

```
BootSequenceScene → TitleScene → UnlockSequenceScene → MainMenuScene
→ MeleeRuleScene → CharaSelectScene → IngameCallSequenceScene → MeleeScene
→ (results, still MeleeScene) → UnlockSequenceScene → CharaSelectScene → …
```

- Pressing A is enough everywhere except character select.
- `FighterManager::is_result_mode` becomes true at the results, but stays true
  afterwards, so only trust it while the scene is `MeleeScene`.

## Reading the screen

Hook `nn::ui2d::Layout::Draw` (found by byte pattern, at `main+0x4b620`) and
walk the pane tree: names, positions (`global_matrix[3]`, `[7]`), visibility
and the text of text boxes.

Useful panes in the `chara_select_base` layout:

| Pane | Meaning |
| --- | --- |
| `set_hand_00` | Player 1's hand cursor |
| `set_btn_04` | "add a player" button (it moves as slots are added) |
| `set_txt_00` with text `P1` / `CPU` / `None` | the tab of each open slot |
| `txt_press` visible with text | "press + to start" is showing |

Pressing A on a tab cycles the slot type: `P1 → CPU`, `None → CPU`.

## The match settings block

Global at **`main+0x52C5180`** (unchanged from 13.0.2). Offsets from it (the plugin's code addresses the records 8 bytes further,
at `+0x43620` and `+0x444C0`, so its field offsets are 8 less):

| Offset | Content |
| --- | --- |
| `+0x78` | time limit in frames (u32) |
| `+0x448` | stage morph interval in frames |
| `+0x450`, `+0x458` | stage A: StageID (u32), hash40 of `stage/<name>/normal` |
| `+0x500`, `+0x508` | stage B (morph target), same layout; hash 0 = morph off |
| `+0x5B0 + 0x260·i` | match entry of player i: +0 character key, +8 fighter kind, +0xA type (0 human, 1 CPU, 2 none) |
| `+0x435E8` | number of open slots on character select |
| `+0x43618 + 0x1C8·i` | character-select record of slot i |
| `+0x444B8 + 0x240·i` | second copy of that record |

Character-select record fields: `+0` slot number, `+4` state (3 = open),
`+8` type (0 human, 1 CPU, 3 none), `+0x10` selected character key,
`+0x18` resolved character key, `+0x20` costume, `+0x21` CPU level.

When to write:

- **Fighters**: at the change to `IngameCallSequenceScene`. The game builds
  the match entries from the records after that point.
- **Stage and time**: at the change to `MeleeScene`, before loading starts.

## Character keys

An 8-byte key: 40-bit hash40 of `ui_chara_<name>` (CRC32 + length), then a
16-bit **row number in the character database**, then `0xC1`.

- The row number must be right. A key with row `0xFFFF` makes the game raise
  an error screen during loading.
- The row is not "fighter kind + 1". Base fighters are 1 to 74, Mii 76 to 78,
  DLC 105 to 120.
- The table was obtained by scanning the game's memory for values shaped like
  keys (`scankeys` command) and matching the hashes against known names.
  `tools/gen_tables.py` rebuilds `src/tables.rs` from such a scan.
- Fighters that the save has not unlocked load and play normally this way.

## Dead ends

- **Opening slots by writing memory.** Copying the CPU record into more slots
  and fixing the counts works up to 4 players, and freezes the game during
  loading from 5 up, also after setting the slot state and the slot count as
  a genuine 8-player setup has them. A few small fields still differed and
  were not explored, and some state may live elsewhere. Clicking the game's own "add player" button is slower
  (about a minute at boot) but reliable, and the slots stay open between matches.
- **Dumping the game code in one write.** A single ~120 MB write aborts the
  game at boot. Writing in 1 MiB chunks works.
- **Per-match memory dumps** fill the disk quickly. They are gone; `debug`
  only enables the state log and the one-time code dump.

## Debug tools kept in the plugin

With an empty `sdcard/shadergen/debug` file the plugin logs its state every
second and dumps the game's code once. Commands can be written, one per line,
to `sdcard/shadergen/cmd.txt`:

```
press A+B <hold> <gap>      stick <x> <y> <ticks>      wait <n>
dump <layout|*> [all]       mem <hexoffset> <hexlen>   poke <hexoffset> <hexbytes>
sym <mangled name>          scankeys                   manual [off]
```

`tools/xref.py` and `tools/disasm.py` work on the dumped code (they need
`numpy` and `capstone`).

## Not done

- Challenger fights after a match are only handled by "press A"; untested.
- No run of several hours has been watched end to end.
- Other modes, alternate costumes, and stage forms (Battlefield / Omega
  versions of each stage) are not covered.
- At boot Ryujinx still rebuilds every pipeline (MoltenVK converts SPIR-V to
  Metal source again). Keeping that result would be a change in Ryujinx, not
  something a game mod can do.
