# KludgeKit

A Linux app for **Royal Kludge (RK) keyboards**: lighting effects, per-key colours with presets
and exact hex/JSON colour maps, key remapping, software macros, per-game profiles with automatic
switching, idle dimming, a top-row (1–0 / F1–F12) indicator, a tray icon and a command line.
It starts with your session and applies your profile at login and whenever the keyboard is
plugged in.

> **Independent project.** Not made by, affiliated with or endorsed by Royal Kludge. It contains no
> proprietary binaries, firmware or code from Royal Kludge. The keyboard protocol was worked out by
> observing how the official software talks to the keyboard, and is documented in
> [docs/PROTOCOL.md](docs/PROTOCOL.md).

## Supported keyboards

| Keyboard | USB ID | Chip | Status |
|---|---|---|---|
| RK61 hot-swap RGB | `0c45:8016` | Sonix | **Supported**: everything above |
| Most other RK models (RK61 older version, RK68, RK84, RK100, …) | `258a:xxxx` | Sinowealth | **Detected**, can't change settings yet |

Check yours: plug the keyboard in by cable and run `lsusb`. If it's an RK keyboard KludgeKit
doesn't support yet, run `kludgekit report` and attach the output to an issue. It reads device
listings only and sends nothing to the keyboard. Support is added model by model: a layout file
(see below) plus a test by someone who owns the keyboard.

## Quick start (prebuilt)

Download from the [Releases page](../../releases/latest), then either:

- **AppImage:** `chmod +x KludgeKit-x86_64.AppImage` and double-click it, or
- **Binary:** extract `kludgekit-<version>-linux-x86_64.tar.gz` and run `sh install.sh`
  (adds KludgeKit to your app menu), or just `./kludgekit`.

The first time, click **Allow access** in the app, or install the udev rule yourself (below).

Coming from **RK61 Keyboard** (the old name)? Your settings and profiles are copied from
`~/.config/rk61-rgb/` the first time KludgeKit starts, and the old menu entry and autostart entry
are replaced.

## udev rule

KludgeKit needs permission to talk to the keyboard (and to type macros) without root. The rule is
[`packaging/60-kludgekit.rules`](packaging/60-kludgekit.rules). It covers the RK61 (`0c45:8016`),
each product ID RK's own software lists for its `258a` keyboards (one by one, so other brands'
devices using the same chip maker are left alone), and `/dev/uinput` for macros. It uses
`TAG+="uaccess"`, which grants access to whoever is logged in at the computer, with no group
membership and no world-writable `MODE`.

```sh
sudo cp packaging/60-kludgekit.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

Unplug and replug the keyboard afterwards. The file must keep a number below 73: `uaccess` is
applied by systemd's `73-seat-late.rules`, so a `99-` rule would be ignored. Distribution packages
should install it to `/usr/lib/udev/rules.d/`.

## Macros

Macros type text and key combinations: `text gg wp`, `keys ctrl+shift+t`, `wait 200`, one step
per line. Write or record them on the **Macros** tab (7 per profile), then give a key
"Macro 1"–"Macro 7" on the **Keys** tab and press **Apply keys**.

How it works: the macro key is remapped in the keyboard to a spare function key (F14–F19 or F24),
and the KludgeKit helper types the macro through a virtual keyboard. So macros work while the
helper runs on this computer (it starts at login), not on another computer or before you log in.
F13 and F20–F23 are never used, because the standard Linux keymap uses them for opening Settings,
muting the microphone and the touchpad. Text is typed as on a US keyboard layout.

Each macro runs **once** per press, **repeats while held**, or **toggles a loop** on and off,
with a pause between rounds you choose (150 ms by default). Pressing a macro key while a macro is
playing stops it, and every key the macro was holding is released, even if the keyboard is
unplugged halfway.

From the command line or a desktop shortcut: `kludgekit macro play 1`.

## Reactive keys

On the **Lighting** tab, turn on **Flash keys when I press them**: a pressed key jumps to the
flash colour (white by default), stays lit while held, and fades back to its own colour (250 ms by
default, 50–3000 ms). **Ripple** also sends a ring of light out to the neighbouring keys. It works
with Static, Per-key colours, Off (keys light up out of darkness) and the software effects (Fire,
Audio meter, Network); the keyboard's built-in effects are animated inside it and frames would
hide them.

**Style** sets what a press does:

| Style | What you see |
| --- | --- |
| Flash | the key lights up and fades back |
| Ripple | a ring of light spreads to the neighbouring keys |
| Crosshair beam | a fading cross along the key's row and column |
| Heatmap / combo | each press heats the key up (brighter, then towards red); it cools down over **Heat decay** |
| Neighbour sparkle | the key and 1–2 random neighbours (within 1.2 keys) light up with a short trail |
| Latch toggle | each press turns a lasting highlight on or off (Caps Lock, crouch, aim) |
| Cooldown timer | a press starts a countdown: dim red pulse, then it blinks bright when ready (presses while it counts are ignored) |

Keys can differ: on **Per-key colours**, switch the **Editing layer** to **Reactive colour** and
click keys to give them their own colour or their own style (a latch on Caps Lock, an 8-second
cooldown on Q), put them back to the profile default, or set them to **disabled / no trigger** so
they never trigger any style (Shift, Tab, a held movement key). A key's own colour replaces the
style's colour, ripples and beams included. Latches, cooldowns and heat end when the profile
changes or KludgeKit stops, so the keyboard is left on its plain colours.

In a profile file (see Importing a profile):

```json
"reactive": {"effect": "crosshair", "color": "#FFFFFF", "fade_ms": 350, "decay_ms": 2000, "cooldown_s": 5},
"keys": {
  "Q": {"base": "#3050FF", "reactive": {"style": "cooldown", "cooldown_s": 8}},
  "CapsLock": {"reactive": {"style": "latch", "color": "#FFB000"}},
  "W": {"reactive": {"style": "heatmap", "color": "#00E5FF"}},
  "LeftShift": {"reactive": null}
}
```

The helper reads key presses from the keyboard's own reports (so only this keyboard counts, and no
extra permission is needed) and streams per-key frames at up to ~30 a second, only while something
is lit or fading: nothing is sent while you're not typing. Frames aren't stored in the keyboard's
memory. If keys flicker or show wrong colours, slow the frames down with
`pkill -f "kludgekit[ ]service"; KLUDGEKIT_FRAME_PAGE_MS=4 kludgekit service`. Command line:
`kludgekit reactive on --color ffffff --fade 250 --style ripple` (also `--decay MS` and
`--cooldown SECONDS`).

## Game profiles

Bind a profile to a game on the **Game** tab (program names like `PathOfExile.exe`, `soh.exe` or
`openmw`, or Steam AppIDs). Then choose when it applies:

- **while the game is running**, or
- **while its window has focus (KDE Plasma)**: alt-tab out and your ★ active profile comes back.
  KludgeKit loads a small KWin script that tells it which window has focus (KWin scripting over
  D-Bus); it only accepts those reports from KWin itself. Macros switch instantly. Lighting and
  keys follow too, but at most once every few seconds, because every switch is written to the
  keyboard's memory.

To see which profile each window gets, stop the background helper and run it in a terminal:
`pkill -f "kludgekit[ ]service"; kludgekit service`. (The `[ ]` stops `pkill` from matching its
own shell.) It logs focus changes, macro plays and reactive keys turning on or off.

## Software effects

Besides the keyboard's built-in effects, the **Effect** list has three that KludgeKit's helper
draws about 30 times a second over your per-key colours (which also stay on the keyboard as its
resting colours):

- **Fire**: flames in deep red, orange and gold rise from the bottom row; Speed sets how fast.
- **Audio meter**: a spectrum of whatever is playing (any output: onboard, USB, Bluetooth,
  virtual), bass on the left, filling from the bottom row. It records the default output's monitor
  with `parec` (or `pw-record`), follows you when you switch outputs, and shows just your colours
  when it's silent or can't record.
- **Network (DDP / E1.31)**: KludgeKit listens for DDP on `127.0.0.1:4048` and E1.31 (sACN) on
  `127.0.0.1:5568`, universe 1 (all changeable; "Local network too" listens on every address).
  Any LED tool that sends to a network device (DDP or E1.31) can paint the keys. LED *n* is the *n*th key in physical order, rows
  top to bottom and left to right (`Esc 1 … Backspace`, `Tab … \`, `Caps … Enter`,
  `LShift … RShift`, `LCtrl Win LAlt Space RAlt Menu RCtrl Fn`); for E1.31, channels from 1 are
  R, G, B per LED. Without a sender, your colours show. Try it with `kludgekit net-test`
  (DDP) or `kludgekit net-test --e131`.

Stopping KludgeKit (Quit, logging out, `kill`, Ctrl+C) finishes the frame being sent and puts the
resting colours back, so keys never stay stuck mid-flash or mid-flame.

## Slay the Spire

KludgeKit can show your Slay the Spire run on the keys, through the CommunicationMod mod (the
game itself runs natively on Linux):

1. Subscribe to **ModTheSpire**, **BaseMod** and **CommunicationMod** on the Steam Workshop.
2. Press **Settings → Game data → Set up Slay the Spire** (or run `kludgekit spire setup`). This
   tells CommunicationMod to start KludgeKit with the game (through a small launcher in
   `~/.local/share/kludgekit/`, so folder names with spaces are fine). Do it again if you move
   the KludgeKit program.
3. Start Slay the Spire with mods (ModTheSpire), tick BaseMod and CommunicationMod, and play.
   The helper has to be running.

| Keys | Show |
| --- | --- |
| 1–0 | the cards in your hand (the game's card hotkeys): attacks red, skills green, powers blue, status grey, curses purple; dim when you can't play them |
| Tab row | HP as a bar: green, yellow, then red and pulsing when low |
| A row | energy, one warm-white key per point; Caps and Enter go blue while you have block |
| Z row | incoming damage: pulsing red if it's more than your block, blue if your block covers it |
| Bottom row | orange in an elite fight, pulsing purple against a boss |

The board flashes red when you lose HP and green when you heal, and glows gold or pulses red
when a run ends. CommunicationMod reports the game only when it's waiting for you, so damage
taken during the enemies' turn shows when your next turn starts. Game data works over any
lighting mode; over one of the keyboard's built-in effects, the effect comes back when the game
closes. Game data is drawn over your profile's colours (or Fire, the audio meter…),
with reactive keys on top, and disappears when the game closes. Turn it off with **Show game
data on the keys**. `kludgekit spire preview < state.json` prints what a CommunicationMod
state would show; `~/.config/kludgekit/spire.log` says what the connector is doing.

Esc, -, = and Backspace show the character's colour (Ironclad red, Silent green, Defect blue,
Watcher purple; modded characters white), which also tints unlit slots.

## Ship of Harkinian

KludgeKit shows Link's hearts, magic and rupees from Ship of Harkinian (the native Linux port
of Ocarina of Time), however you start the game:

| Keys | Show |
| --- | --- |
| 1–0, Q–P | hearts, two rows of ten like the game: full red (pinker with double defence), part hearts dimmer, empty containers dark; they pulse at one heart |
| A row | the magic meter in green, once you have magic |
| Z row | rupees in gold against the smallest wallet that holds them; green when full |
| Space | your tunic: Kokiri green, Goron red, Zora blue |
| Rest of the bottom row | the time of day: night blue, dawn and dusk orange, day sky blue |

The board flashes red when you're hurt and green when you heal, and pulses red when Link falls.
Link a profile to `soh.elf` on the Game tab to switch to it while you play.

The game doesn't share this data, so KludgeKit reads it from the game's memory (read-only; it
recognises the save data by its shape, so game updates don't need new addresses). On Bazzite and
most distributions (`kernel.yama.ptrace_scope = 1`) a program may only read programs it started,
so other apps can't read, say, your browser's memory. Two ways to work with that:

- **Once:** **Settings → Game data → Allow KludgeKit to read games** (asks for your password;
  `setcap cap_sys_ptrace=ep` on the KludgeKit program, needed again after replacing it with a new
  build). Then the helper finds the running game by itself every 2 seconds, whether you start it
  from Steam, a shortcut or a terminal. **Allow for all programs** turns the restriction off for
  every program instead (survives updates, less safe).
- **Without that:** start the game from KludgeKit (**Launch Ship of Harkinian**, the **Add to app
  menu** entry, or `kludgekit soh launch /path/to/soh.appimage`), so it's KludgeKit's own child.

`kludgekit soh doctor` checks every step (permission, process, save data, helper) while the game
runs; `~/.config/kludgekit/soh.log` says what it's doing.

## Resident Evil 4 (2005)

The Steam release (`bio4.exe`, running under Proton) shows on the keyboard while you play, however
you start it. KludgeKit never launches it:

| Keys | Show |
| --- | --- |
| 1–0 | Leon's health in the game's colours: green above half, orange down to a quarter, red (pulsing) below |
| Q–P | Ashley's health, while she's with you |
| Space | Leon's health colour |
| Esc, -, =, Backspace | who you're playing: Leon blue, Ashley orange, Ada red, HUNK grey, Krauser olive, Wesker gold |

The board flashes red when you're hurt and green when you heal, and pulses red when you die. On
the title screen and in menus the keyboard shows your profile as usual. Link a profile to `bio4.exe`
on the Game tab to switch to it while you play.

The game data is read from the game's memory, like Ship of Harkinian above, so it needs
**Settings → Game data → Allow KludgeKit to read games** once (Steam starts the game, not KludgeKit).
KludgeKit finds the game's data through its code (the patterns re4_tweaks uses), not fixed
addresses. `kludgekit re4 doctor` checks each step while the game runs;
`~/.config/kludgekit/re4.log` says what the helper is doing.

Other connectors can use the same layer: send per-key colours to UDP `127.0.0.1:47663` (format
in `src/overlay.rs`).

## Applying

Edits only change the preview until you apply them, and applying never switches the keyboard to
another profile:

- On the profile the keyboard is showing (the header says **Applied ✓** or **● Apply
  changes**), Apply saves your changes and sends them to the keyboard.
- On any other profile, the buttons say **Save**: your changes are saved, and the keyboard keeps
  showing what it shows (the header names it). The profile appears with your changes when its
  game has focus or when you make it ★ active.
- Double-clicking a profile in the list, or **Use this profile**, is how you switch: it makes the
  profile active and sends it.

KludgeKit remembers which profile was last sent and keeps a fingerprint of the lighting and key
settings the keyboard last accepted, whether from the app, the helper (game switching) or the
command line.

## Exact colours

On **Per-key colours**, type or paste a hex code (`#ff8800`, `ff8800` or `#f80`) next to the
paint colour, or open **Exact colours** and paste a colour map:

```json
{"Esc": "#ff0000", "Q": "#00ff88", "Space": [0, 128, 255]}
```

Keys can be named by id or keycap label, and a whole profile file works too. **Copy current
colours** gives you the map of the profile you're editing. From the command line:
`kludgekit colors export > mine.json` and `kludgekit colors import mine.json --apply`.

## Importing a profile

**Import** under the profile list (or `kludgekit profile import FILE`) adds a whole profile from JSON:

```json
{
  "name": "Metroid Prime",
  "match": { "window_class": "PrimeRecomp", "title_contains": "Metroid Prime" },
  "lighting": {
    "mode": "per_key",
    "base_color": "#140905",
    "reactive": { "enabled": true, "effect": "ripple", "color": "#39FF14", "fade_ms": 550 },
    "keys": { "W": "#FF5A00", "LeftShift": "#FF5A00" }
  }
}
```

- **name** (required, up to 40 characters).
- **match** (optional): `window_class` and/or `title_contains` (both must match when both are
  given; case doesn't matter), `process` (a name or a list), `steam_app_id` (a number or a list).
  Window rules work with KDE focus switching, which importing turns on.
- **lighting**: `mode` is `per_key`, `off` or an effect (`kludgekit modes`); `base_color` fills
  every key you don't list (required for `per_key`); optional `brightness` and `speed` (0 to 15)
  and `direction` (0 to 3).
- **lighting.reactive** (optional): `effect` is `flash`, `ripple`, `crosshair`, `heatmap`,
  `sparkle`, `latch` or `cooldown`; `fade_ms` is 50 to 3000; `decay_ms` (heatmap) 200 to 10000;
  `cooldown_s` 0.5 to 600; `enabled` defaults to true.
- **lighting.keys** values are a colour, or `{"base": "#FF5A00", "reactive": …}` where
  `reactive` is a colour, `null` (the key never triggers), `"inherit"` (the profile's), or
  `{"color": "#00E5FF", "style": "latch", "cooldown_s": 8}` (any part; a cooldown time on its
  own makes it a cooldown key). Either `base` or `reactive` can be left out.
- **lighting.mode** can also be `fire`, `audio` or `network`.
- Keys are named by key ids (`LShift`, `Caps`) or common names (`LeftShift`, `LeftCtrl`,
  `CapsLock`, `Escape`, `KEY_W`, `KeyW`, `Digit1`, `[`). Colours are `#RRGGBB` in any case.

Every problem in the file is listed at once and nothing changes until it's all valid. A profile
with the same name is never overwritten: press **Replace it** (or add `--replace`) to update its
lighting, colours, reactive keys and links. Its key remaps, notes and macros stay.

## Layout files

Each keyboard model is described by a JSON layout file: key positions, labels, key-map slots and
LED numbers. The built-in ones are in [`layouts/`](layouts/). To work on a new model, put a file in
`~/.config/kludgekit/layouts/` and check it with `kludgekit layouts`. A file there can add a model
but never replaces a built-in one.

To try a layout without the keyboard, use **Settings → Test a layout**, or run
`KLUDGEKIT_SIMULATE=<layout id> kludgekit`. The simulation shows "Simulated" in the connection bar
and never touches a keyboard: what it "sends" is only recorded, and its profiles are kept in
`~/.config/kludgekit/simulated/<layout id>/`, apart from your real ones. The connection bar shows
the model, its USB ID, and **Verified** (checked on a real keyboard, like the RK61 `0c45:8016`) or
**Experimental**.

## Build from source

Needs [Rust](https://rustup.rs) (1.95 or newer) and a C linker:

```sh
# Debian/Ubuntu: sudo apt install build-essential git   Fedora: sudo dnf install gcc git   Arch: sudo pacman -S base-devel git
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && source ~/.cargo/env
git clone https://github.com/777elysium/k61-keyboard-linux
cd k61-keyboard-linux
sh install.sh      # builds, installs to ~/.local/bin and adds KludgeKit to your app menu
```

On immutable distributions (Bazzite, Silverblue and similar), run those steps inside a Distrobox
container (`distrobox create -n kk-build -i registry.fedoraproject.org/fedora:latest && distrobox enter kk-build`).
Your home folder is shared, so the app installs for your normal desktop.

Other build commands: `cargo test` runs the tests (including golden tests that pin the exact bytes
sent to the RK61), and `sh build-appimage.sh` builds the AppImage.

## Good to know

- **Start with the computer** (Settings, on by default) runs the helper at login. It applies your
  profile at login and when the keyboard is plugged in, and runs macros, game switching, idle
  dimming and the tray icon. It only starts writing at login once you've applied something from
  KludgeKit, so a fresh install never changes lighting you haven't chosen. Desktops without XDG
  autostart (i3, sway, Hyprland): add `exec kludgekit service` to your config.
- The tray icon: click to open the app, right-click to switch profiles or **Quit KludgeKit**, which
  closes the window and stops the helper (it starts again at your next login). Closing just the
  window keeps the helper running. Opening KludgeKit while it's open brings the open window
  forward instead of starting another one. On GNOME it needs the
  AppIndicator extension (already included on Bazzite).
- Settings and profiles live in `~/.config/kludgekit/` (profiles are plain JSON in `profiles/`).
- Every lighting change is saved in the keyboard's memory, so the app avoids rapid writes: only on
  Apply, at login or plug-in, when a game starts or stops, or when idle dimming kicks in.
- The app never sends firmware commands. Keys acting up? **Keys → Reset all keys**. Full factory
  reset: hold Fn + Space for 3 seconds.
- Command line: `kludgekit --help`.
- Fn-layer remapping isn't possible yet: the keyboard handles Fn internally and its Fn-layer
  format isn't known.

## License

[MIT](LICENSE) © 2026 Elysium777
