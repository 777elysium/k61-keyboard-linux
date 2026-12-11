# RK61 hot-swap RGB (Sonix, USB 0c45:8016) configuration protocol

Notes for anyone who wants to support this keyboard in another tool. They were worked out by
studying how Royal Kludge's own Windows software (GamingForceZ RGB RK61, version 1.0.1.1)
talks to the keyboard. The lighting commands are confirmed on real hardware with `rk61ctl.py`.

## Transport

- Use HID **feature reports** on the keyboard's **first interface** (interface 0, the boot keyboard
  interface). Its report descriptor declares one 64-byte feature report without a report ID.
- Every report is 64 bytes of data. On Linux hidraw and Windows `HidD_SetFeature`, that means a
  65-byte buffer with byte 0 = `0x00` (report ID), then the 64 data bytes.
- This only works over the USB cable.

## Control commands and replies

After each **control command** the host reads a feature report back (65 bytes, report ID 0).
Data byte 3 (buffer index 4) is the status:

| Status | Meaning |
|---|---|
| `0x01` | OK |
| `0xFF` | Busy: send the same command again and read again |

The official software waits about 2 ms between sending a command and reading the reply.

| Command (first data bytes) | Meaning |
|---|---|
| `04 18` | Begin a transaction |
| `04 SS 00 00 00 00 00 00 NN` | Select section `SS` and say that `NN` data pages follow |
| `04 02` | Save |
| `04 F0` | Apply |

## Writing a section

1. `04 18` (read the reply)
2. `04 SS ... NN` with `NN` at data byte 8 (read the reply)
3. `NN` data pages of 64 bytes each. **No reply is read** for data pages.
4. `04 02` (read the reply)
5. `04 F0` (read the reply)

| Section | Pages | Contents |
|---|---|---|
| `0x11` | 10 (640 bytes) | Key mapping |
| `0x13` | 18 (1152 bytes) | Lighting |

The software uses other sections too (`0x15`, `0x19`, ...), probably for macros and the Fn layer.
They are not documented here.

## Per-key frame (`0x20`, 8 pages)

What RK's software streams (about every 30 ms) for animated per-key lighting. Unlike the sections
above it has no "begin" and no "apply":

1. `04 20 00 00 00 00 00 00 08` (read the reply)
2. 8 data pages: up to 128 entries of `[LED position, R, G, B]`, in any order, zero-filled
3. `04 02` (read the reply)

Checked on a real RK61 (0c45:8016): a frame shows immediately, and after unplugging and replugging
the keyboard is back to its stored lighting, so frames are **not** saved in the keyboard's memory
and can be streamed. A frame stays on the keys until something replaces it (another frame, a
lighting write, or a replug). KludgeKit's reactive keys use this; `kludgekit frame-test` sends one.

## Lighting section (`0x13`, 1152 bytes)

| Offset | Size | Contents |
|---|---|---|
| `0x000` | 20 × 16 | One preset record per effect, effect 1 first |
| `0x200` | 144 × 4 | Per-key colours used by effect 20, `[0x80, R, G, B]` per LED |
| `0x440` | 16 | The **active** effect record |

Effect record (16 bytes):

| Byte | Meaning |
|---|---|
| 0 | Effect ID, 1 to 19 (see below); `0x80` for effect 20 |
| 1, 2, 3 | Red, green, blue |
| 8 | Colour type: `1` = random colours, `0` = the colour in bytes 1 to 3 |
| 9 | Brightness, 0 to 15 |
| 10 | Speed, 0 to 15 |
| 11 | Direction, 0 to 3 |
| 14, 15 | `AA 55` |

Effect IDs: 1 Static, 2 SingleOn, 3 SingleOff, 4 Glittering, 5 Falling, 6 Colourful, 7 Breath,
8 Spectrum, 9 Outward, 10 Scrolling, 11 Rolling, 12 Rotating, 13 Explode, 14 Launch, 15 Ripples,
16 Flowing, 17 Pulsating, 18 Tilt, 19 Shuttle, 20 Close backlight / per-key colours.

The official software's default for every preset is colour `FF E1 00`, colour type 1 (random),
brightness 15, speed 10 and direction 0 (direction 3 for effect 10).

## Key mapping section (`0x11`, 640 bytes)

- One 4-byte record per **matrix position**, at offset `4 × position`.
- An all-zero record means the key keeps its normal function.
- Bytes 638 and 639 are `AA 55`.

Record formats:

| Record | Meaning |
|---|---|
| `02 00 KK 00` | Type HID key `KK` |
| `02 MM 00 00` | Modifier key, `MM` = bit mask (`01` LCtrl, `02` LShift, `04` LAlt, `08` LWin, `10` RCtrl, `20` RShift, `40` RAlt, `80` RWin) |
| `02 MM KK 00` | Key with a modifier |
| `03 CC 00 00` | Media key (consumer usage low byte): `CD` play/pause, `B7` stop, `B6` previous, `B5` next, `E9` volume up, `EA` volume down, `E2` mute |
| `01 01 01 00` / `01 01 02 00` / `01 01 04 00` | Left / right / middle click |
| `01 01 08 00` / `01 01 10 00` | Mouse buttons 4 / 5 |
| `01 03 01 00` / `01 03 FF 00` | Scroll up / down |
| `05 03 00 00` | Disabled |

Matrix positions for the RK61 (ANSI). The top-left key, Esc / \`, is at the backtick position:

| Key | Pos | Key | Pos | Key | Pos | Key | Pos |
|---|---|---|---|---|---|---|---|
| Esc/\` | 19 | 1–0 | 20–29 | - | 30 | = | 31 |
| Backspace | 103 | Tab | 37 | Q W E R T Y U I O P | 38–47 | [ | 48 |
| ] | 49 | \\ | 67 | Caps | 55 | A S D F G H J K L | 56–64 |
| ; | 65 | ' | 66 | Enter | 85 | LShift | 73 |
| Z X C V B N M | 74–80 | , | 81 | . | 82 | / | 83 |
| RShift | 84 | LCtrl | 91 | LWin | 92 | LAlt | 93 |
| Space | 94 | RAlt | 95 | Menu | 97 | RCtrl | 98 |

The LED table (lighting section, per-key colours) uses the same positions, except Menu = 96,
RCtrl = 97 and Fn = 98.
