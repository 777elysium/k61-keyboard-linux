#!/usr/bin/env python3
"""
rk61ctl - lighting, key and profile settings for the Royal Kludge RK61 hot-swap RGB keyboard
(Sonix chip, USB 0c45:8016) on Linux and Windows.

Run with no arguments to open the app window (it opens in your web browser, no extra packages
needed). Don't use sudo for the window: it asks for permission itself.
Command line:
    python3 rk61ctl.py info
    python3 rk61ctl.py modes
    python3 rk61ctl.py set --mode breath --color ff0000 --brightness 15 --speed 8
    python3 rk61ctl.py set --mode spectrum
    python3 rk61ctl.py off
    python3 rk61ctl.py keys caps=esc          (Caps Lock now types Esc)
    python3 rk61ctl.py keys caps=disabled
    python3 rk61ctl.py keys reset             (all keys back to normal)
    python3 rk61ctl.py profile list
    python3 rk61ctl.py profile use Gaming     (sends that profile's lights and keys)
    add --dry-run to print the packets without sending anything

Uses only the Python standard library (Linux: /dev/hidraw; Windows: hid.dll via ctypes).
The keyboard must be plugged in by USB cable.

The protocol comes from RK's own Windows software for this keyboard
(GamingForceZ-RGB-RK61-Setup-1.0.1.1, which lists vid 0c45 pid 8016): settings are written as
"sections" of 64-byte pages, and every control command is answered by the keyboard.
This tool never sends firmware/bootloader commands.
"""
import argparse
import glob
import json
import os
import sys
import time

IS_WINDOWS = sys.platform == "win32"
if not IS_WINDOWS:
    import fcntl

VID, PID = 0x0C45, 0x8016

# ---------------------------------------------------------------- lighting data

# Effect IDs as the keyboard numbers them (1-based). (name, uses_color, uses_direction)
MODES = [
    ("static", True, False),
    ("single-on", True, False),
    ("single-off", True, False),
    ("glittering", True, False),
    ("falling", True, False),
    ("colourful", False, False),
    ("breath", True, False),
    ("spectrum", False, False),
    ("outward", True, False),
    ("scrolling", False, True),
    ("rolling", False, True),
    ("rotating", False, True),
    ("explode", True, False),
    ("launch", True, False),
    ("ripples", True, False),
    ("flowing", False, True),
    ("pulsating", False, False),
    ("tilt", False, True),
    ("shuttle", False, True),
    ("off", False, False),
]
MODE_IDS = {name: i + 1 for i, (name, _, _) in enumerate(MODES)}
MODE_OFF = 20

SEC_KEYMAP, SEC_LIGHT = 0x11, 0x13
KEYMAP_PAGES, LIGHT_PAGES = 10, 18
LED_COUNT = 144


def _light_record(mode, rgb, random_color, brightness, speed, direction):
    rec = bytearray(16)
    rec[0] = mode
    rec[1:4] = bytes(rgb)
    rec[8] = 1 if random_color else 0  # 1 = random colours, 0 = the colour above
    rec[9] = brightness
    rec[10] = speed
    rec[11] = direction
    rec[14], rec[15] = 0xAA, 0x55
    return rec


def build_light_section(mode, rgb=(255, 255, 255), random_color=False,
                        brightness=15, speed=10, direction=0):
    """1152-byte lighting section: 20 effect presets, per-key table, then the active effect."""
    data = bytearray(64 * LIGHT_PAGES)
    chosen = _light_record(mode, rgb, random_color, brightness, speed, direction)
    for i in range(20):
        m = i + 1
        s = 16 * i
        if m == MODE_OFF:
            data[s] = 0x80
            data[s + 9] = brightness if mode == MODE_OFF else 15
            data[s + 14], data[s + 15] = 0xAA, 0x55
            base = 0xD0 + 16 * i
            for k in range(LED_COUNT):  # per-key colours, all black
                data[base + 4 * k] = 0x80
        elif m == mode:
            data[s:s + 16] = chosen
        else:  # the software's factory default for each preset
            data[s:s + 16] = _light_record(m, (0xFF, 0xE1, 0x00), True, 15, 10,
                                           3 if m == 10 else 0)
    active = bytearray(chosen)
    if mode == MODE_OFF:
        active[0] = 0x80
    data[0x440:0x450] = active
    return bytes(data)


# ---------------------------------------------------------------- key data

# RK61 layout from the RK software: (label, key code, x, y, w, h, matrix position)
LAYOUT = [
    ("Esc", 0x35, 0, 0, 40, 40, 19), ("1", 0x1E, 42, 0, 40, 40, 20), ("2", 0x1F, 85, 0, 40, 40, 21),
    ("3", 0x20, 127, 0, 40, 40, 22), ("4", 0x21, 170, 0, 40, 40, 23), ("5", 0x22, 212, 0, 40, 40, 24),
    ("6", 0x23, 254, 0, 40, 40, 25), ("7", 0x24, 296, 0, 40, 40, 26), ("8", 0x25, 339, 0, 40, 40, 27),
    ("9", 0x26, 381, 0, 40, 40, 28), ("0", 0x27, 423, 0, 40, 40, 29), ("-", 0x2D, 466, 0, 40, 40, 30),
    ("=", 0x2E, 510, 0, 40, 40, 31), ("Backspace", 0x2A, 552, 0, 80, 40, 103),
    ("Tab", 0x2B, 0, 43, 62, 40, 37), ("Q", 0x14, 64, 43, 40, 40, 38), ("W", 0x1A, 107, 43, 40, 40, 39),
    ("E", 0x08, 149, 43, 40, 40, 40), ("R", 0x15, 191, 43, 40, 40, 41), ("T", 0x17, 233, 43, 40, 40, 42),
    ("Y", 0x1C, 276, 43, 40, 40, 43), ("U", 0x18, 318, 43, 40, 40, 44), ("I", 0x0C, 361, 43, 40, 40, 45),
    ("O", 0x12, 403, 43, 40, 40, 46), ("P", 0x13, 446, 43, 40, 40, 47), ("[", 0x2F, 488, 43, 40, 40, 48),
    ("]", 0x30, 531, 43, 40, 40, 49), ("\\", 0x31, 572, 43, 60, 40, 67),
    ("Caps", 0x39, 0, 86, 74, 40, 55), ("A", 0x04, 76, 86, 40, 40, 56), ("S", 0x16, 118, 86, 40, 40, 57),
    ("D", 0x07, 160, 86, 40, 40, 58), ("F", 0x09, 202, 86, 40, 40, 59), ("G", 0x0A, 246, 86, 40, 40, 60),
    ("H", 0x0B, 288, 86, 40, 40, 61), ("J", 0x0D, 330, 86, 40, 40, 62), ("K", 0x0E, 372, 86, 40, 40, 63),
    ("L", 0x0F, 414, 86, 40, 40, 64), (";", 0x33, 456, 86, 40, 40, 65), ("'", 0x34, 498, 86, 40, 40, 66),
    ("Enter", 0x28, 540, 86, 92, 40, 85),
    ("Shift", 0xE1, 0, 128, 94, 40, 73), ("Z", 0x1D, 96, 128, 40, 40, 74), ("X", 0x1B, 138, 128, 40, 40, 75),
    ("C", 0x06, 180, 128, 40, 40, 76), ("V", 0x19, 222, 128, 40, 40, 77), ("B", 0x05, 265, 128, 40, 40, 78),
    ("N", 0x11, 308, 128, 40, 40, 79), ("M", 0x10, 350, 128, 40, 40, 80), (",", 0x36, 393, 128, 40, 40, 81),
    (".", 0x37, 435, 128, 40, 40, 82), ("/", 0x38, 477, 128, 40, 40, 83),
    ("Shift", 0xE5, 520, 128, 112, 40, 84),
    ("Ctrl", 0xE0, 0, 170, 52, 40, 91), ("Win", 0xE3, 54, 170, 52, 40, 92), ("Alt", 0xE2, 108, 170, 52, 40, 93),
    ("Space", 0x2C, 162, 170, 262, 40, 94), ("Alt", 0xE6, 426, 170, 50, 40, 95),
    ("Menu", 0x65, 478, 170, 50, 40, 97), ("Ctrl", 0xE4, 530, 170, 50, 40, 98),
    ("Fn", None, 582, 170, 50, 40, None),
]
KEY_POS = {code: pos for _, code, _, _, _, _, pos in LAYOUT if code is not None}

# What a key can do: name -> (group, 4-byte record the keyboard stores)
TARGETS = {}
for _i, _c in enumerate("ABCDEFGHIJKLMNOPQRSTUVWXYZ"):
    TARGETS[_c] = ("Keys", (2, 0, 0x04 + _i, 0))
for _i, _c in enumerate("1234567890"):
    TARGETS[_c] = ("Keys", (2, 0, 0x1E + _i, 0))
for _n, _v in [("Enter", 0x28), ("Esc", 0x29), ("Backspace", 0x2A), ("Tab", 0x2B), ("Space", 0x2C),
               ("-", 0x2D), ("=", 0x2E), ("[", 0x2F), ("]", 0x30), ("\\", 0x31), (";", 0x33),
               ("'", 0x34), ("`", 0x35), (",", 0x36), (".", 0x37), ("/", 0x38), ("Caps Lock", 0x39)]:
    TARGETS[_n] = ("Keys", (2, 0, _v, 0))
for _i in range(12):
    TARGETS["F%d" % (_i + 1)] = ("Keys", (2, 0, 0x3A + _i, 0))
for _n, _v in [("Print Screen", 0x46), ("Scroll Lock", 0x47), ("Pause", 0x48), ("Insert", 0x49),
               ("Home", 0x4A), ("Page Up", 0x4B), ("Delete", 0x4C), ("End", 0x4D),
               ("Page Down", 0x4E), ("Right", 0x4F), ("Left", 0x50), ("Down", 0x51), ("Up", 0x52),
               ("Menu", 0x65)]:
    TARGETS[_n] = ("Keys", (2, 0, _v, 0))
for _i, _n in enumerate(["Left Ctrl", "Left Shift", "Left Alt", "Left Win",
                         "Right Ctrl", "Right Shift", "Right Alt", "Right Win"]):
    TARGETS[_n] = ("Modifiers", (2, 1 << _i, 0, 0))
for _n, _v in [("Play / Pause", 0xCD), ("Stop", 0xB7), ("Previous track", 0xB6),
               ("Next track", 0xB5), ("Volume up", 0xE9), ("Volume down", 0xEA), ("Mute", 0xE2)]:
    TARGETS[_n] = ("Media", (3, _v, 0, 0))
for _n, _v in [("Left click", (1, 1, 1)), ("Right click", (1, 1, 2)), ("Middle click", (1, 1, 4)),
               ("Scroll up", (1, 3, 1)), ("Scroll down", (1, 3, 0xFF)),
               ("Mouse button 4", (1, 1, 8)), ("Mouse button 5", (1, 1, 0x10))]:
    TARGETS[_n] = ("Mouse", _v + (0,))
TARGETS["Disabled"] = ("Other", (5, 3, 0, 0))


def build_keymap_section(mapping):
    """640-byte key section. Keys left out keep their normal function (all-zero record)."""
    data = bytearray(64 * KEYMAP_PAGES)
    for code, name in mapping.items():
        pos = KEY_POS[int(code)]
        data[4 * pos:4 * pos + 4] = bytes(TARGETS[name][1])
    data[638], data[639] = 0xAA, 0x55
    return bytes(data)


if IS_WINDOWS:
    CONFIG_DIR = os.path.join(os.environ.get("APPDATA") or os.path.expanduser("~"), "RK61 Keyboard")
else:
    CONFIG_DIR = os.path.join(os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config"),
                              "rk61-lighting")
PROFILES_FILE = os.path.join(CONFIG_DIR, "profiles.json")
OLD_KEYMAP_FILE = os.path.join(CONFIG_DIR, "keymap2.json")
DEFAULT_LIGHT = {"mode": "static", "color": "#6c8cff", "random": False,
                 "brightness": 15, "speed": 10, "direction": 0}


def _clean_light(light):
    out = dict(DEFAULT_LIGHT)
    for k, v in (light or {}).items():
        if k in out:
            out[k] = v
    if out["mode"] not in MODE_IDS:
        out["mode"] = "static"
    return out


def _clean_keys(keys):
    out = {}
    for k, v in (keys or {}).items():
        try:
            if int(k) in KEY_POS and v in TARGETS:
                out[str(int(k))] = v
        except ValueError:
            pass
    return out


def load_profiles():
    """{"active": name, "profiles": {name: {"light": {...}, "keys": {code: target}}}}"""
    try:
        with open(PROFILES_FILE) as f:
            store = json.load(f)
        profiles = {str(n): {"light": _clean_light(p.get("light")), "keys": _clean_keys(p.get("keys"))}
                    for n, p in store.get("profiles", {}).items()}
    except (OSError, ValueError, AttributeError):
        keys = {}
        try:  # bring over keys saved by the previous version
            with open(OLD_KEYMAP_FILE) as f:
                keys = _clean_keys(json.load(f))
        except (OSError, ValueError, AttributeError):
            pass
        store, profiles = {}, {"Default": {"light": dict(DEFAULT_LIGHT), "keys": keys}}
    if not profiles:
        profiles = {"Default": {"light": dict(DEFAULT_LIGHT), "keys": {}}}
    active = store.get("active") if store.get("active") in profiles else next(iter(profiles))
    return {"active": active, "profiles": profiles}


def save_profiles(store):
    os.makedirs(CONFIG_DIR, exist_ok=True)
    tmp = PROFILES_FILE + ".tmp"
    with open(tmp, "w") as f:
        json.dump(store, f, indent=1)
    os.replace(tmp, PROFILES_FILE)


def load_keymap():
    store = load_profiles()
    return {int(k): v for k, v in store["profiles"][store["active"]]["keys"].items()}


def save_keymap(mapping):
    store = load_profiles()
    store["profiles"][store["active"]]["keys"] = _clean_keys({str(k): v for k, v in mapping.items()})
    save_profiles(store)


def save_light(light):
    store = load_profiles()
    store["profiles"][store["active"]]["light"] = _clean_light(light)
    save_profiles(store)


def apply_profile(kb, profile):
    light = profile["light"]
    color = None if light["random"] else parse_color(light["color"])
    kb.set_lighting(light["mode"], color, light["brightness"], light["speed"], light["direction"])
    kb.set_keymap({int(k): v for k, v in profile["keys"].items()})


# ---------------------------------------------------------------- device access

def _hidiocsfeature(length):
    # _IOC(_IOC_WRITE | _IOC_READ, 'H', 0x06, length)
    return (3 << 30) | (length << 16) | (ord("H") << 8) | 0x06


def _parse_descriptor(desc):
    """Return (has_vendor_usage_page, {feature report ID: size in bytes})."""
    vendor = False
    bits = {}
    rid = rsize = rcount = 0
    stack = []
    i = 0
    while i < len(desc):
        b = desc[i]
        if b == 0xFE:  # long item
            if i + 1 >= len(desc):
                break
            i += 3 + desc[i + 1]
            continue
        size = (0, 1, 2, 4)[b & 0x03]
        tag = b & 0xFC
        data = int.from_bytes(desc[i + 1:i + 1 + size], "little")
        if tag == 0x04 and data >= 0xFF00:   # Usage Page (vendor defined)
            vendor = True
        elif tag == 0x84:                    # Report ID
            rid = data
        elif tag == 0x74:                    # Report Size
            rsize = data
        elif tag == 0x94:                    # Report Count
            rcount = data
        elif tag == 0xA4:                    # Push
            stack.append((rid, rsize, rcount))
        elif tag == 0xB4 and stack:          # Pop
            rid, rsize, rcount = stack.pop()
        elif tag == 0xB0:                    # Feature
            bits[rid] = bits.get(rid, 0) + rsize * rcount
        i += 1 + size
    return vendor, {k: (v + 7) // 8 for k, v in bits.items()}


class _WinHid:
    """Minimal Windows HID access through hid.dll / setupapi.dll (ctypes, no extra packages)."""

    def __init__(self):
        import ctypes
        from ctypes import wintypes as w
        self.c, self.w = ctypes, w

        class GUID(ctypes.Structure):
            _fields_ = [("Data1", w.DWORD), ("Data2", w.WORD), ("Data3", w.WORD),
                        ("Data4", ctypes.c_ubyte * 8)]

        class SP_DEVICE_INTERFACE_DATA(ctypes.Structure):
            _fields_ = [("cbSize", w.DWORD), ("InterfaceClassGuid", GUID), ("Flags", w.DWORD),
                        ("Reserved", ctypes.c_void_p)]

        class HIDD_ATTRIBUTES(ctypes.Structure):
            _fields_ = [("Size", w.ULONG), ("VendorID", w.USHORT), ("ProductID", w.USHORT),
                        ("VersionNumber", w.USHORT)]

        class HIDP_CAPS(ctypes.Structure):
            _fields_ = [("Usage", w.USHORT), ("UsagePage", w.USHORT),
                        ("InputReportByteLength", w.USHORT), ("OutputReportByteLength", w.USHORT),
                        ("FeatureReportByteLength", w.USHORT), ("Reserved", w.USHORT * 17),
                        ("NumberLinkCollectionNodes", w.USHORT),
                        ("NumberInputButtonCaps", w.USHORT), ("NumberInputValueCaps", w.USHORT),
                        ("NumberInputDataIndices", w.USHORT), ("NumberOutputButtonCaps", w.USHORT),
                        ("NumberOutputValueCaps", w.USHORT), ("NumberOutputDataIndices", w.USHORT),
                        ("NumberFeatureButtonCaps", w.USHORT), ("NumberFeatureValueCaps", w.USHORT),
                        ("NumberFeatureDataIndices", w.USHORT)]

        self.GUID, self.IFDATA = GUID, SP_DEVICE_INTERFACE_DATA
        self.ATTR, self.CAPS = HIDD_ATTRIBUTES, HIDP_CAPS
        P, vp = ctypes.POINTER, ctypes.c_void_p
        self.hid = hid = ctypes.WinDLL("hid.dll", use_last_error=True)
        self.sa = sa = ctypes.WinDLL("setupapi.dll", use_last_error=True)
        self.k32 = k32 = ctypes.WinDLL("kernel32.dll", use_last_error=True)
        hid.HidD_GetHidGuid.argtypes = [P(GUID)]
        hid.HidD_GetHidGuid.restype = None
        hid.HidD_GetAttributes.argtypes = [w.HANDLE, P(HIDD_ATTRIBUTES)]
        hid.HidD_GetAttributes.restype = w.BOOLEAN
        hid.HidD_GetPreparsedData.argtypes = [w.HANDLE, P(vp)]
        hid.HidD_GetPreparsedData.restype = w.BOOLEAN
        hid.HidD_FreePreparsedData.argtypes = [vp]
        hid.HidD_FreePreparsedData.restype = w.BOOLEAN
        hid.HidP_GetCaps.argtypes = [vp, P(HIDP_CAPS)]
        hid.HidP_GetCaps.restype = w.LONG
        for fn in (hid.HidD_SetFeature, hid.HidD_GetFeature):
            fn.argtypes = [w.HANDLE, vp, w.ULONG]
            fn.restype = w.BOOLEAN
        sa.SetupDiGetClassDevsW.argtypes = [P(GUID), w.LPCWSTR, w.HWND, w.DWORD]
        sa.SetupDiGetClassDevsW.restype = vp
        sa.SetupDiEnumDeviceInterfaces.argtypes = [vp, vp, P(GUID), w.DWORD, P(SP_DEVICE_INTERFACE_DATA)]
        sa.SetupDiEnumDeviceInterfaces.restype = w.BOOL
        sa.SetupDiGetDeviceInterfaceDetailW.argtypes = [vp, P(SP_DEVICE_INTERFACE_DATA), vp, w.DWORD,
                                                        P(w.DWORD), vp]
        sa.SetupDiGetDeviceInterfaceDetailW.restype = w.BOOL
        sa.SetupDiDestroyDeviceInfoList.argtypes = [vp]
        sa.SetupDiDestroyDeviceInfoList.restype = w.BOOL
        k32.CreateFileW.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, vp, w.DWORD, w.DWORD, w.HANDLE]
        k32.CreateFileW.restype = w.HANDLE
        k32.CloseHandle.argtypes = [w.HANDLE]
        k32.CloseHandle.restype = w.BOOL
        self.INVALID = ctypes.c_void_p(-1).value

    def paths(self):
        c = self.c
        guid = self.GUID()
        self.hid.HidD_GetHidGuid(c.byref(guid))
        h = self.sa.SetupDiGetClassDevsW(c.byref(guid), None, None, 0x02 | 0x10)  # PRESENT|INTERFACE
        if h in (None, self.INVALID):
            return []
        out = []
        try:
            i = 0
            while True:
                data = self.IFDATA()
                data.cbSize = c.sizeof(data)
                if not self.sa.SetupDiEnumDeviceInterfaces(h, None, c.byref(guid), i, c.byref(data)):
                    break
                i += 1
                need = self.w.DWORD(0)
                self.sa.SetupDiGetDeviceInterfaceDetailW(h, c.byref(data), None, 0, c.byref(need), None)
                if need.value < 8:
                    continue
                buf = c.create_string_buffer(need.value)
                c.memmove(buf, (8 if c.sizeof(c.c_void_p) == 8 else 6).to_bytes(4, "little"), 4)
                if self.sa.SetupDiGetDeviceInterfaceDetailW(h, c.byref(data), buf, need, None, None):
                    out.append(c.wstring_at(c.addressof(buf) + 4))
        finally:
            self.sa.SetupDiDestroyDeviceInfoList(h)
        return out

    def open(self, path, access):
        h = self.k32.CreateFileW(path, access, 0x1 | 0x2, None, 3, 0, None)  # share r/w, OPEN_EXISTING
        return None if h in (None, self.INVALID) else h

    def caps(self, handle):
        c = self.c
        pp = c.c_void_p()
        if not self.hid.HidD_GetPreparsedData(handle, c.byref(pp)):
            return None
        try:
            caps = self.CAPS()
            if self.hid.HidP_GetCaps(pp, c.byref(caps)) != 0x00110000:  # HIDP_STATUS_SUCCESS
                return None
            return caps
        finally:
            self.hid.HidD_FreePreparsedData(pp)

    def set_feature(self, handle, buf):
        b = self.c.create_string_buffer(bytes(buf), len(buf))
        if not self.hid.HidD_SetFeature(handle, b, len(buf)):
            raise OSError(self.c.get_last_error(), "HidD_SetFeature failed")

    def get_feature(self, handle, length):
        b = self.c.create_string_buffer(length)  # first byte 0 = report ID
        if not self.hid.HidD_GetFeature(handle, b, length):
            raise OSError(self.c.get_last_error(), "HidD_GetFeature failed")
        return bytearray(b.raw)

    def close(self, handle):
        self.k32.CloseHandle(handle)


_WIN = None


def _win():
    global _WIN
    if _WIN is None:
        _WIN = _WinHid()
    return _WIN


def _win_find_interfaces():
    win = _win()
    want = "vid_%04x&pid_%04x" % (VID, PID)
    found = []
    for path in win.paths():
        if want not in path.lower():
            continue
        h = win.open(path, 0)  # access 0 works even for keyboard collections
        if h is None:
            continue
        try:
            caps = win.caps(h)
        finally:
            win.close(h)
        if caps is None:
            continue
        flen = caps.FeatureReportByteLength
        iface = next((part[:5] for part in path.lower().split("&") if part.startswith("mi_")), "?")
        found.append({"node": path, "vendor": caps.UsagePage >= 0xFF00, "feature": flen > 1,
                      "features": {0: flen - 1} if flen > 1 else {}, "iface": iface,
                      "descriptor": b""})
    found.sort(key=lambda d: (not any(sz >= 63 for sz in d["features"].values()),
                              d["iface"] != "mi_00"))
    return found


def find_interfaces():
    """List the keyboard's HID interfaces, best candidate first."""
    if IS_WINDOWS:
        return _win_find_interfaces()
    want = "HID_ID=0003:%08X:%08X" % (VID, PID)
    found = []
    for sysdir in sorted(glob.glob("/sys/class/hidraw/hidraw*")):
        try:
            with open(os.path.join(sysdir, "device", "uevent")) as f:
                uevent = f.read().upper()
        except OSError:
            continue
        if want not in uevent:
            continue
        try:
            with open(os.path.join(sysdir, "device", "report_descriptor"), "rb") as f:
                desc = f.read()
        except OSError:
            desc = b""
        vendor, features = _parse_descriptor(desc)
        iface = os.path.basename(os.path.realpath(os.path.join(sysdir, "device", "..")))
        found.append({
            "node": "/dev/" + os.path.basename(sysdir),
            "vendor": vendor,
            "feature": bool(features),
            "features": features,
            "iface": iface,
            "descriptor": desc,
        })
    # Vendor page + feature reports is where config commands go; then any with feature reports.
    def big(d):  # has a feature report large enough for a 64-byte command
        return any(sz >= 63 for sz in d["features"].values())
    found.sort(key=lambda d: (not (d["vendor"] and big(d)), not big(d), not d["feature"]))
    return found


def _hidiocgfeature(length):
    # _IOC(_IOC_WRITE | _IOC_READ, 'H', 0x07, length)
    return (3 << 30) | (length << 16) | (ord("H") << 8) | 0x07


class Keyboard:
    def __init__(self, node=None, dry_run=False, verbose=False):
        self.dry_run = dry_run
        self.verbose = verbose or dry_run
        self.fd = None
        self.log = []
        if dry_run:
            self.node = node or "(dry run)"
            return
        ifaces = [d for d in find_interfaces() if d["feature"]]
        if node is not None:
            ifaces = [d for d in ifaces if d["node"] == node] or [{"node": node}]
        if not ifaces:
            raise RuntimeError(
                "Keyboard (0c45:8016) not found. Plug it in with the USB cable. "
                "Run 'python3 rk61ctl.py info' to see what was detected.")
        self.node = ifaces[0]["node"]
        if IS_WINDOWS:
            win = _win()
            self.fd = win.open(self.node, 0xC0000000) or win.open(self.node, 0)
            if self.fd is None:
                raise RuntimeError("Windows wouldn't let the app open the keyboard. Close other "
                                   "keyboard software (like the RK driver) and try again.")
            return
        try:
            self.fd = os.open(self.node, os.O_RDWR)
        except PermissionError:
            raise RuntimeError("Permission denied on %s. Open the app and press Allow access, "
                               "or run with sudo." % self.node)

    def _show(self, tag, buf):
        line = "%s %s ..." % (tag, " ".join("%02x" % b for b in buf[:12]))
        self.log.append(line)
        if self.verbose:
            print("  " + line)

    def send(self, payload):
        """One 64-byte feature report (report ID 0)."""
        buf = b"\x00" + bytes(payload).ljust(64, b"\x00")[:64]
        self._show("->", buf[1:])
        if self.dry_run:
            return
        if IS_WINDOWS:
            _win().set_feature(self.fd, buf)
        else:
            fcntl.ioctl(self.fd, _hidiocsfeature(len(buf)), buf)

    def read(self):
        buf = bytearray(65)
        if self.dry_run:
            buf[4] = 1
        elif IS_WINDOWS:
            buf = _win().get_feature(self.fd, len(buf))
        else:
            fcntl.ioctl(self.fd, _hidiocgfeature(len(buf)), buf, True)
        self._show("<-", buf[1:])
        return bytes(buf[1:])

    def command(self, payload):
        """Send a control command and read the keyboard's answer, like RK's software does.
        Returns the status byte (1 = OK)."""
        self.send(payload)
        time.sleep(0.004)
        reply = self.read()
        if reply[3] == 0xFF:  # busy: try once more
            self.send(payload)
            time.sleep(0.004)
            reply = self.read()
        return reply[3]

    def write_section(self, section, data, pages):
        status = []
        status.append(self.command(bytes([0x04, 0x18])))           # begin
        header = bytearray(64)
        header[0], header[1], header[8] = 0x04, section, pages
        status.append(self.command(header))                         # which section, how many pages
        for i in range(pages):
            self.send(data[64 * i:64 * (i + 1)])
            time.sleep(0.004)
        status.append(self.command(bytes([0x04, 0x02])))            # save
        status.append(self.command(bytes([0x04, 0xF0])))            # apply
        # RK's own software reads these replies but never acts on them, and some steps can
        # answer 0 even when the change works. Only give up if the keyboard never said OK.
        if not any(s == 1 for s in status):
            raise RuntimeError("The keyboard didn't respond (replies: %s). "
                               "Run 'rk61ctl.py debug' and share the output." %
                               " ".join("%02x" % s for s in status))
        return status

    def close(self):
        if self.fd is not None:
            if IS_WINDOWS:
                _win().close(self.fd)
            else:
                os.close(self.fd)
            self.fd = None

    def set_lighting(self, mode, color=None, brightness=15, speed=10, direction=0):
        """mode: name or 1-based id. color: (r,g,b), or None for random colours."""
        mode_id = MODE_IDS[mode] if isinstance(mode, str) else int(mode)
        if not 1 <= mode_id <= 20:
            raise ValueError("mode out of range")
        data = build_light_section(
            mode_id, color or (255, 255, 255), color is None,
            max(0, min(15, int(brightness))), max(0, min(15, int(speed))),
            max(0, min(3, int(direction))))
        return self.write_section(SEC_LIGHT, data, LIGHT_PAGES)

    def set_keymap(self, mapping):
        """mapping: {key code from LAYOUT: TARGETS name}. Empty = every key normal."""
        return self.write_section(SEC_KEYMAP, build_keymap_section(mapping), KEYMAP_PAGES)


def parse_color(text):
    t = text.strip().lstrip("#")
    if len(t) != 6:
        raise argparse.ArgumentTypeError("color must be 6 hex digits, e.g. ff8800")
    try:
        return tuple(int(t[i:i + 2], 16) for i in (0, 2, 4))
    except ValueError:
        raise argparse.ArgumentTypeError("color must be 6 hex digits, e.g. ff8800")


# ---------------------------------------------------------------- GUI (opens in a browser window)

# The uaccess tag only works in rule files that sort before 73-seat-late.rules.
RULE_PATH = "/etc/udev/rules.d/60-rk61.rules"
OLD_RULE_PATH = "/etc/udev/rules.d/99-rk61.rules"
RULE_TEXT = ('SUBSYSTEM=="hidraw", ATTRS{idVendor}=="0c45", ATTRS{idProduct}=="8016", '
             'MODE="0660", TAG+="uaccess"\n')


def device_status(node=None):
    ifaces = [d for d in find_interfaces() if d["feature"]]
    if node is None and not ifaces:
        return {"state": "missing"}
    node = node or ifaces[0]["node"]
    if IS_WINDOWS or os.access(node, os.R_OK | os.W_OK):
        return {"state": "ready", "node": node}
    return {"state": "permission", "node": node}


def grant_access():
    """Install the udev rule with a graphical password prompt (pkexec)."""
    import shutil
    import subprocess
    import tempfile
    if not shutil.which("pkexec"):
        return False, ("No graphical password prompt (pkexec) found. In a terminal run:  "
                       "echo '%s' | sudo tee %s && sudo udevadm control --reload-rules && "
                       "sudo udevadm trigger" % (RULE_TEXT.strip(), RULE_PATH))
    fd, tmp = tempfile.mkstemp(prefix="rk61-", suffix=".rules")
    with os.fdopen(fd, "w") as f:
        f.write(RULE_TEXT)
    os.chmod(tmp, 0o644)
    script = ("rm -f '%s' && install -m 644 '%s' '%s' && udevadm control --reload-rules && "
              "udevadm trigger --subsystem-match=hidraw --action=add && udevadm settle"
              % (OLD_RULE_PATH, tmp, RULE_PATH))
    try:
        r = subprocess.run(["pkexec", "sh", "-c", script], capture_output=True, text=True)
    finally:
        os.unlink(tmp)
    if r.returncode != 0:
        return False, "Access was not granted (%s)." % (r.stderr.strip() or "cancelled")
    for _ in range(6):
        time.sleep(0.5)
        if device_status()["state"] == "ready":
            return True, "Access granted ✓"
    return True, "Rule installed. Unplug the keyboard and plug it back in."


PAGE = r"""<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>RK61 Keyboard</title>
<style>
:root{color-scheme:dark;--bg:#15171c;--card:#1f2229;--line:#2d313b;--text:#e8eaf0;--dim:#8b90a0;--acc:#6c8cff;--warn:#ffc371}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--text);
font:15px/1.4 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;display:flex;justify-content:center}
main{width:min(700px,100%);padding:28px 20px}
h1{font-size:20px;margin:0 0 4px}.sub{color:var(--dim);margin:0 0 18px;font-size:13px}
.card{background:var(--card);border:1px solid var(--line);border-radius:14px;padding:18px;margin-bottom:14px}
.row{display:flex;align-items:center;justify-content:space-between;gap:12px;margin:12px 0}
.row:first-child{margin-top:0}.row:last-child{margin-bottom:0}
label{color:var(--dim);font-size:13px}
select{-webkit-appearance:none;appearance:none;background:#14161b url("data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='6'><path d='M0 0l5 6 5-6z' fill='%238b90a0'/></svg>") no-repeat right 10px center;color:var(--text);border:1px solid var(--line);border-radius:8px;padding:7px 28px 7px 9px;width:60%}
select:disabled{color:var(--dim)}
option,optgroup{background:#1f2229;color:var(--text)}
input[type=text],input:not([type]){background:#14161b;color:var(--text);border:1px solid var(--line);border-radius:8px;padding:7px}
input[type=range]{width:55%;accent-color:var(--acc)}.val{width:22px;text-align:right;color:var(--dim)}
input[type=color]{width:56px;height:32px;border:none;background:none;padding:0;cursor:pointer}
.btns{display:flex;gap:10px}.btns button{flex:1;padding:11px;border-radius:10px;border:none;font-size:15px;cursor:pointer}
.primary{background:var(--acc);color:#fff}.ghost{background:#2a2e38;color:var(--text)}
button:disabled{opacity:.4;cursor:default}
#dot{width:9px;height:9px;border-radius:50%;background:#777;display:inline-block;margin-right:7px}
#perm{display:none;background:#2b2516;border-color:#5a4a1e}#perm p{margin:0 0 10px;font-size:14px}
#msg{min-height:20px;color:var(--dim);font-size:13px;text-align:center;margin-top:10px}
.off{opacity:.35;pointer-events:none}
.tabs{display:flex;gap:6px;margin-bottom:14px}.tabs button{flex:1;padding:9px;border-radius:10px;
border:1px solid var(--line);background:none;color:var(--dim);cursor:pointer;font-size:14px}
.tabs button.on{background:var(--card);color:var(--text);border-color:var(--acc)}
#kb{position:relative;width:100%}
.k{position:absolute;border-radius:6px;border:1px solid var(--line);background:#2a2e38;color:var(--text);
font-size:11px;cursor:pointer;padding:1px;display:flex;flex-direction:column;align-items:center;
justify-content:center;line-height:1.1;overflow:hidden}
.k small{color:var(--warn);font-size:9px}.k.ch{border-color:var(--warn)}.k.sel{outline:2px solid var(--acc)}
.k.fn{opacity:.4;cursor:default}
#pick{display:flex;gap:10px;align-items:center;margin-top:14px;font-size:14px}#pick select{flex:1;width:auto}
.note{color:var(--dim);font-size:12px;margin:12px 0 0}
.sm{padding:7px 12px;border-radius:8px;border:none;cursor:pointer;font-size:13px}
#profbar{padding:12px 18px}
</style></head><body><main>
<h1>RK61 Keyboard</h1>
<p class="sub"><span id="dot"></span><span id="state">Checking…</span></p>
<div class="card" id="profbar"><div class="row"><label>Profile</label>
 <span style="display:flex;gap:8px;flex:1;justify-content:flex-end">
 <select id="prof" style="width:auto;flex:1;max-width:260px"></select>
 <button class="ghost sm" id="pnew">New</button><button class="ghost sm" id="pren">Rename</button>
 <button class="ghost sm" id="pdel">Delete</button></span></div></div>
<div class="tabs"><button class="on" data-tab="light">Lighting</button><button data-tab="keys">Keys</button></div>
<div class="card" id="perm"><p>Linux needs your permission once before this app can change the keyboard.</p>
<div class="btns"><button class="primary" id="grant">Allow access</button></div></div>

<section id="tab-light">
<div class="card">
 <div class="row"><label>Effect</label><select id="mode"></select></div>
 <div class="row" id="colorRow"><label>Color</label>
  <span style="display:flex;align-items:center;gap:12px">
  <label style="display:flex;gap:6px;align-items:center"><input type="checkbox" id="random">Random colors</label>
  <input type="color" id="color" value="#6c8cff"></span></div>
 <div class="row"><label>Brightness</label><input type="range" id="bright" min="0" max="15" value="15"><span class="val" id="bv">15</span></div>
 <div class="row" id="speedRow"><label>Speed</label><input type="range" id="speed" min="0" max="15" value="10"><span class="val" id="sv">10</span></div>
 <div class="row" id="dirRow"><label>Direction</label><select id="dir">
  <option value="0">Direction 1</option><option value="1">Direction 2</option>
  <option value="2">Direction 3</option><option value="3">Direction 4</option></select></div>
</div>
<div class="btns"><button class="primary" id="apply">Apply</button><button class="ghost" id="lightsoff">Lights off</button></div>
</section>

<section id="tab-keys" style="display:none">
<div class="card"><div id="kb"></div>
 <div id="pick"><span id="pickname">Click a key, or press it on your keyboard, to change it.</span><select id="target" style="display:none"></select></div>
 <p class="note">Changes are sent when you press Apply keys. Reset all keys puts every key back to normal.</p></div>
<div class="btns"><button class="primary" id="applykeys">Apply keys</button><button class="ghost" id="resetkeys">Reset all keys</button></div>
</section>
<div id="msg"></div>
</main><script>
const T="__TOKEN__", MODES=__MODES__, LAYOUT=__LAYOUT__, TARGETS=__TARGETS__;
const $=id=>document.getElementById(id); let ready=false;
const api=(p,b)=>fetch(p,{method:b?"POST":"GET",headers:{"X-Token":T,"Content-Type":"application/json"},
  body:b?JSON.stringify(b):undefined}).then(r=>r.json());
const nice=s=>s.replace(/-/g," ").replace(/^./,c=>c.toUpperCase());
MODES.forEach(m=>{const o=document.createElement("option");o.value=m[0];o.textContent=m[0]=="off"?"Off":nice(m[0]);$("mode").appendChild(o)});
function sync(){const m=MODES.find(x=>x[0]==$("mode").value);
  $("colorRow").classList.toggle("off",!m[1]);$("dirRow").classList.toggle("off",!m[2]);
  $("speedRow").classList.toggle("off",m[0]=="static"||m[0]=="off");$("color").disabled=$("random").checked}
$("mode").onchange=sync;$("random").onchange=sync;
$("bright").oninput=()=>$("bv").textContent=$("bright").value;
$("speed").oninput=()=>$("sv").textContent=$("speed").value;
document.querySelectorAll(".tabs button").forEach(b=>b.onclick=()=>{
  document.querySelectorAll(".tabs button").forEach(x=>x.classList.toggle("on",x==b));
  $("tab-light").style.display=b.dataset.tab=="light"?"":"none";
  $("tab-keys").style.display=b.dataset.tab=="keys"?"":"none";$("msg").textContent="";if(b.dataset.tab=="keys")drawKb()});
function show(s){const map={ready:["#4ade80","Keyboard connected"],missing:["#f87171","Keyboard not found. Plug in the USB cable"],
  permission:["#facc15","Keyboard found, needs permission"]};const [c,t]=map[s.state]||["#777",s.state];
  $("dot").style.background=c;$("state").textContent=t;$("perm").style.display=s.state=="permission"?"block":"none";
  ready=s.state=="ready";["apply","lightsoff","applykeys","resetkeys"].forEach(i=>$(i).disabled=!ready)}
function poll(){api("/api/status").then(show).catch(()=>{$("state").textContent="App closed";$("dot").style.background="#777"})}
async function send(body){$("msg").textContent="Sending…";const r=await api("/api/apply",body);$("msg").textContent=r.message;poll()}
$("apply").onclick=()=>{const m=MODES.find(x=>x[0]==$("mode").value);
  send({mode:m[0],color:(m[1]&&!$("random").checked)?$("color").value:null,brightness:+$("bright").value,
    speed:+$("speed").value,direction:+$("dir").value,
    save:{mode:m[0],color:$("color").value,random:$("random").checked,brightness:+$("bright").value,
      speed:+$("speed").value,direction:+$("dir").value}})};
$("lightsoff").onclick=()=>{$("mode").value="off";sync();
  send({mode:"off",color:null,brightness:15,speed:0,direction:0,save:{mode:"off",color:$("color").value,
    random:$("random").checked,brightness:+$("bright").value,speed:+$("speed").value,direction:+$("dir").value}})};
$("grant").onclick=async()=>{$("grant").disabled=true;$("msg").textContent="Waiting for your password…";
  const r=await api("/api/grant",{});$("msg").textContent=r.message;$("grant").disabled=false;poll()};

// ---- keys
let keymap={}, sel=null;
const groups={};Object.keys(TARGETS).forEach(n=>{const g=TARGETS[n];(groups[g]=groups[g]||[]).push(n)});
{const d=document.createElement("option");d.value="";d.textContent="Normal (default)";$("target").appendChild(d);
 Object.keys(groups).forEach(g=>{const og=document.createElement("optgroup");og.label=g;
  groups[g].forEach(n=>{const o=document.createElement("option");o.value=n;o.textContent=n;og.appendChild(o)});$("target").appendChild(og)})}
function drawKb(){const kb=$("kb");const W=kb.clientWidth||620, s=W/632;kb.innerHTML="";kb.style.height=(210*s)+"px";
  LAYOUT.forEach(([label,code,x,y,w,h])=>{const k=document.createElement("button");k.className="k";
   Object.assign(k.style,{left:x*s+"px",top:y*s+"px",width:w*s+"px",height:h*s+"px"});
   if(code===null){k.classList.add("fn");k.textContent=label}else{const t=keymap[code];
    k.innerHTML=label+(t?"<small>→ "+t+"</small>":"");if(t)k.classList.add("ch");
    if(sel&&sel[1]==code)k.classList.add("sel");k.onclick=()=>selectCode(code)}
   kb.appendChild(k)})}
function selectCode(code){const k=LAYOUT.find(x=>x[1]==code);if(!k)return;sel=[k[0],code];
  $("pickname").textContent=k[0]+" does:";$("target").style.display="";$("target").value=keymap[code]||"";drawKb()}
$("target").onchange=()=>{if(!sel)return;const v=$("target").value;if(v)keymap[sel[1]]=v;else delete keymap[sel[1]];drawKb()};
const EV={Escape:0x35,Backquote:0x35,Enter:0x28,Backspace:0x2A,Tab:0x2B,Space:0x2C,Minus:0x2D,Equal:0x2E,
 BracketLeft:0x2F,BracketRight:0x30,Backslash:0x31,Semicolon:0x33,Quote:0x34,Comma:0x36,Period:0x37,Slash:0x38,
 CapsLock:0x39,ContextMenu:0x65,ControlLeft:0xE0,ShiftLeft:0xE1,AltLeft:0xE2,MetaLeft:0xE3,ControlRight:0xE4,
 ShiftRight:0xE5,AltRight:0xE6};
for(let i=0;i<26;i++)EV["Key"+String.fromCharCode(65+i)]=4+i;for(let i=1;i<=9;i++)EV["Digit"+i]=0x1D+i;EV.Digit0=0x27;
document.addEventListener("keydown",ev=>{if($("tab-keys").style.display=="none"||ev.target.tagName=="SELECT")return;
  const c=EV[ev.code];if(c===undefined)return;ev.preventDefault();selectCode(c)});
window.addEventListener("resize",()=>{if($("tab-keys").style.display!="none")drawKb()});
async function sendKeys(map){$("msg").textContent="Sending…";const r=await api("/api/keys",{map});
  $("msg").textContent=r.message;if(r.ok){keymap=r.map;drawKb()}}
$("applykeys").onclick=()=>sendKeys(keymap);
$("resetkeys").onclick=()=>{if(confirm("Put every key back to normal?"))sendKeys({})};
// ---- profiles
function fillLight(l){$("mode").value=l.mode;$("color").value=l.color;$("random").checked=l.random;
  $("bright").value=l.brightness;$("bv").textContent=l.brightness;$("speed").value=l.speed;$("sv").textContent=l.speed;
  $("dir").value=l.direction;sync()}
function loadProfiles(r){$("prof").innerHTML="";r.names.forEach(n=>{const o=document.createElement("option");
  o.value=n;o.textContent=n;$("prof").appendChild(o)});$("prof").value=r.active;fillLight(r.light);keymap=r.keys;
  $("pdel").disabled=r.names.length<2;if($("tab-keys").style.display!="none")drawKb()}
async function prof(body,busy){if(busy)$("msg").textContent=busy;const r=await api("/api/profile",body);
  if(r.names)loadProfiles(r);$("msg").textContent=r.message||"";poll()}
$("prof").onchange=()=>prof({action:"switch",name:$("prof").value},"Switching profile…");
$("pnew").onclick=()=>{const n=prompt("Name for the new profile (it starts as a copy of this one):");if(n&&n.trim())prof({action:"new",name:n.trim()})};
$("pren").onclick=()=>{const n=prompt("New name:",$("prof").value);if(n&&n.trim())prof({action:"rename",name:$("prof").value,newname:n.trim()})};
$("pdel").onclick=()=>{if(confirm("Delete profile \""+$("prof").value+"\"?"))prof({action:"delete",name:$("prof").value})};
api("/api/profiles").then(loadProfiles);
sync();poll();setInterval(poll,2500);
</script></body></html>"""


def profiles_view(store, message=""):
    cur = store["profiles"][store["active"]]
    return {"active": store["active"], "names": list(store["profiles"]),
            "light": cur["light"], "keys": cur["keys"], "message": message}


def profile_action(body, node=None, dry_run=False):
    store = load_profiles()
    action, name = body.get("action"), str(body.get("name") or "").strip()[:40]
    profiles = store["profiles"]
    if action == "new":
        if not name or name in profiles:
            return profiles_view(store, "That name is empty or already used.")
        profiles[name] = json.loads(json.dumps(profiles[store["active"]]))
        store["active"] = name
        save_profiles(store)
        return profiles_view(store, "Created \u201c%s\u201d \u2713" % name)
    if name not in profiles:
        return profiles_view(store, "No profile called \u201c%s\u201d." % name)
    if action == "rename":
        new = str(body.get("newname") or "").strip()[:40]
        if not new or new in profiles:
            return profiles_view(store, "That name is empty or already used.")
        store["profiles"] = {(new if n == name else n): p for n, p in profiles.items()}
        if store["active"] == name:
            store["active"] = new
        save_profiles(store)
        return profiles_view(store, "Renamed \u2713")
    if action == "delete":
        if len(profiles) < 2:
            return profiles_view(store, "You need at least one profile.")
        del profiles[name]
        if store["active"] == name:
            store["active"] = next(iter(profiles))
            save_profiles(store)
            return profile_action({"action": "switch", "name": store["active"]}, node, dry_run)
        save_profiles(store)
        return profiles_view(store, "Deleted \u2713")
    if action == "switch":
        kb = Keyboard(node, dry_run=dry_run)
        try:
            apply_profile(kb, profiles[name])
        finally:
            kb.close()
        store["active"] = name
        save_profiles(store)
        return profiles_view(store, "Switched to \u201c%s\u201d \u2713" % name)
    return profiles_view(store, "Unknown action.")


def run_gui(node=None, dry_run=False, open_browser=True):
    import http.server
    import secrets
    import threading
    import webbrowser

    token = secrets.token_urlsafe(16)
    last_seen = [time.time()]
    page = (PAGE.replace("__TOKEN__", token)
            .replace("__MODES__", json.dumps([[n, c, d] for n, c, d in MODES]))
            .replace("__LAYOUT__", json.dumps([list(k[:6]) for k in LAYOUT]))
            .replace("__TARGETS__", json.dumps({n: g for n, (g, _) in TARGETS.items()})))

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def _json(self, obj, code=200):
            data = json.dumps(obj).encode()
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def _authed(self):
            if self.headers.get("X-Token") != token:
                self._json({"message": "forbidden"}, 403)
                return False
            last_seen[0] = time.time()
            return True

        def do_GET(self):
            if self.path == "/?t=" + token:
                data = page.encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
            elif self.path == "/api/status":
                if self._authed():
                    self._json({"state": "ready"} if dry_run else device_status(node))
            elif self.path == "/api/keys":
                if self._authed():
                    self._json({"map": {str(k): v for k, v in load_keymap().items()}})
            elif self.path == "/api/profiles":
                if self._authed():
                    self._json(profiles_view(load_profiles()))
            else:
                self.send_error(404)

        def _with_keyboard(self, fn):
            kb = Keyboard(node, dry_run=dry_run)
            try:
                return fn(kb)
            finally:
                kb.close()

        def do_POST(self):
            if not self._authed():
                return
            length = int(self.headers.get("Content-Length") or 0)
            try:
                body = json.loads(self.rfile.read(length) or b"{}")
            except ValueError:
                body = {}
            try:
                if self.path == "/api/apply":
                    color = body.get("color")
                    color = parse_color(color) if color else None
                    self._with_keyboard(lambda kb: kb.set_lighting(
                        body.get("mode", "static"), color, body.get("brightness", 15),
                        body.get("speed", 10), body.get("direction", 0)))
                    if body.get("save"):
                        save_light(body["save"])
                    self._json({"ok": True, "message": "Applied ✓"})
                elif self.path == "/api/keys":
                    mapping = {int(k): v for k, v in (body.get("map") or {}).items()
                               if int(k) in KEY_POS and v in TARGETS}
                    self._with_keyboard(lambda kb: kb.set_keymap(mapping))
                    save_keymap(mapping)
                    self._json({"ok": True, "message": "Keys applied ✓" if mapping else
                                "All keys back to normal ✓",
                                "map": {str(k): v for k, v in mapping.items()}})
                elif self.path == "/api/profile":
                    self._json(profile_action(body, node, dry_run))
                elif self.path == "/api/grant":
                    ok, msg = grant_access()
                    self._json({"ok": ok, "message": msg})
                else:
                    self.send_error(404)
            except (RuntimeError, OSError, ValueError, KeyError, argparse.ArgumentTypeError) as e:
                self._json({"ok": False, "message": "Error: %s" % e})

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    url = "http://127.0.0.1:%d/?t=%s" % (server.server_address[1], token)

    def watchdog():  # quit once the window has been closed for a while
        while True:
            time.sleep(3)
            if time.time() - last_seen[0] > 20:
                server.shutdown()
                return
    threading.Thread(target=watchdog, daemon=True).start()

    print("RK61 Keyboard app is running at:\n  " + url)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        if open_browser:
            how = open_app_window(url)
            if how == "closed":             # our own GTK window was closed: quit now
                server.shutdown()
                return 0
            if not how:
                webbrowser.open(url)        # last resort: a normal browser tab
                print("Close the browser tab to quit.")
        thread.join()                       # ends when the window stops checking in
    except KeyboardInterrupt:
        server.shutdown()
    return 0


APP_DIR = getattr(sys, "_MEIPASS", os.path.dirname(os.path.abspath(__file__)))
ICON = os.path.join(APP_DIR, "rk61-lighting.svg")


def _gtk_window(url):
    """Show the app in its own GTK window with an embedded web view (WebKitGTK)."""
    try:
        import gi
        gi.require_version("Gtk", "3.0")
    except (ImportError, ValueError):
        return False
    for ver in ("4.1", "4.0"):
        try:
            gi.require_version("WebKit2", ver)
            break
        except ValueError:
            continue
    else:
        return False
    try:
        from gi.repository import Gtk, WebKit2
    except ImportError:
        return False
    win = Gtk.Window(title="RK61 Keyboard")
    win.set_default_size(760, 660)
    win.set_wmclass("rk61-lighting", "RK61 Keyboard")
    if os.path.exists(ICON):
        try:
            win.set_icon_from_file(ICON)
        except Exception:
            pass
    view = WebKit2.WebView()
    view.load_uri(url)
    win.add(view)
    win.connect("destroy", Gtk.main_quit)
    win.show_all()
    Gtk.main()
    return "closed"


def _chromium_app_window(url):
    """Chrome/Chromium-family 'app mode': a plain window with no tabs or address bar."""
    import shutil
    import subprocess
    for name in ("chromium", "chromium-browser", "google-chrome", "google-chrome-stable",
                 "brave-browser", "brave", "microsoft-edge", "vivaldi"):
        exe = shutil.which(name)
        if not exe:
            continue
        profile = os.path.join(CONFIG_DIR, "window")
        os.makedirs(profile, exist_ok=True)
        try:
            subprocess.Popen([exe, "--app=" + url, "--user-data-dir=" + profile,
                                     "--window-size=780,720", "--class=rk61-lighting",
                                     "--no-first-run", "--no-default-browser-check"],
                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except OSError:
            continue
        return "launched"
    return False


def _windows_app_window(url):
    """Microsoft Edge (on every Windows 10/11 PC) or Chrome in app mode."""
    import subprocess
    candidates = []
    for env in ("ProgramFiles(x86)", "ProgramFiles", "LocalAppData"):
        base = os.environ.get(env)
        if base:
            candidates += [os.path.join(base, "Microsoft", "Edge", "Application", "msedge.exe"),
                           os.path.join(base, "Google", "Chrome", "Application", "chrome.exe")]
    for exe in candidates:
        if not os.path.exists(exe):
            continue
        profile = os.path.join(CONFIG_DIR, "window")
        os.makedirs(profile, exist_ok=True)
        try:
            subprocess.Popen([exe, "--app=" + url, "--user-data-dir=" + profile,
                                     "--window-size=780,760", "--no-first-run",
                                     "--no-default-browser-check"])
        except OSError:
            continue
        return "launched"
    return False


def open_app_window(url):
    if IS_WINDOWS:
        return _windows_app_window(url)
    return _gtk_window(url) or _chromium_app_window(url)


# ---------------------------------------------------------------- command line

KEY_NAMES = {"esc": 0x35, "escape": 0x35, "`": 0x35, "caps": 0x39, "capslock": 0x39, "tab": 0x2B,
             "enter": 0x28, "backspace": 0x2A, "space": 0x2C, "lshift": 0xE1, "rshift": 0xE5,
             "lctrl": 0xE0, "rctrl": 0xE4, "lalt": 0xE2, "ralt": 0xE6, "win": 0xE3, "menu": 0x65}
for _lbl, _code, *_ in LAYOUT:
    if _code is not None and len(_lbl) == 1:
        KEY_NAMES.setdefault(_lbl.lower(), _code)


def main(argv=None):
    p = argparse.ArgumentParser(description="Lighting and keys for the Royal Kludge RK61 (0c45:8016).")
    p.add_argument("--device", help="hidraw node to use (auto-detected if omitted)")
    sub = p.add_subparsers(dest="cmd")
    g = sub.add_parser("gui", help="open the app window (default)")
    g.add_argument("--dry-run", action="store_true")
    g.add_argument("--no-browser", action="store_true")
    sub.add_parser("info", help="show the detected keyboard")
    sub.add_parser("modes", help="list lighting effects")
    sub.add_parser("debug", help="technical details to share when something doesn't work")
    s = sub.add_parser("set", help="set a lighting effect")
    s.add_argument("--mode", default="static", choices=[m[0] for m in MODES])
    s.add_argument("--color", type=parse_color, help="hex color like ff0000; omit for random colors")
    s.add_argument("--brightness", type=int, default=15, choices=range(16))
    s.add_argument("--speed", type=int, default=10, choices=range(16))
    s.add_argument("--direction", type=int, default=1, choices=range(1, 5))
    s.add_argument("--dry-run", action="store_true")
    o = sub.add_parser("off", help="turn the lights off")
    o.add_argument("--dry-run", action="store_true")
    pr = sub.add_parser("profile", help="profile list  |  profile use NAME")
    pr.add_argument("what", choices=["list", "use"])
    pr.add_argument("name", nargs="?")
    pr.add_argument("--dry-run", action="store_true")
    k = sub.add_parser("keys", help="remap keys: keys caps=esc  |  keys caps=disabled  |  keys reset")
    k.add_argument("changes", nargs="+")
    k.add_argument("--dry-run", action="store_true")
    args = p.parse_args(argv)

    if args.cmd in (None, "gui"):
        return run_gui(args.device, getattr(args, "dry_run", False),
                       not getattr(args, "no_browser", False))
    if args.cmd == "modes":
        for i, (name, col, d) in enumerate(MODES):
            extra = ", ".join(x for x, on in (("color", col), ("direction", d)) if on)
            print("%2d  %-11s %s" % (i + 1, name, "(" + extra + ")" if extra else ""))
        return 0
    if args.cmd == "profile":
        store = load_profiles()
        if args.what == "list":
            for n in store["profiles"]:
                print(("* " if n == store["active"] else "  ") + n)
            return 0
        try:
            r = profile_action({"action": "switch", "name": args.name or ""}, args.device, args.dry_run)
        except (RuntimeError, OSError, ValueError) as e:
            print("Error: %s" % e, file=sys.stderr)
            return 1
        print(r["message"])
        return 0
    if args.cmd in ("info", "debug"):
        ifaces = find_interfaces()
        if not ifaces:
            print("No 0c45:8016 device found. Plug in the USB cable.")
            return 1
        for d in ifaces:
            print("%s  interface=%s  features=%s  access=%s" % (
                d["node"], d["iface"], d["features"],
                "yes" if IS_WINDOWS or os.access(d["node"], os.R_OK | os.W_OK) else "no"))
        if args.cmd == "debug":
            try:
                kb = Keyboard(args.device, verbose=True)
                print("\nReading one status report from %s (changes nothing):" % kb.node)
                kb.read()
                kb.close()
            except (RuntimeError, OSError) as e:
                print("\n" + str(e))
        return 0

    try:
        kb = Keyboard(args.device, dry_run=args.dry_run)
    except RuntimeError as e:
        print(e, file=sys.stderr)
        return 1
    try:
        if args.cmd == "off":
            kb.set_lighting("off")
        elif args.cmd == "set":
            kb.set_lighting(args.mode, args.color, args.brightness, args.speed, args.direction - 1)
            save_light({"mode": args.mode, "random": args.color is None,
                        "color": "#%02x%02x%02x" % (args.color or (108, 140, 255)),
                        "brightness": args.brightness, "speed": args.speed,
                        "direction": args.direction - 1})
        elif args.cmd == "keys":
            if args.changes == ["reset"]:
                mapping = {}
            else:
                mapping = load_keymap()
                targets = {n.lower().replace(" ", ""): n for n in TARGETS}
                for ch in args.changes:
                    a, _, b = ch.lower().partition("=")
                    b = b.replace(" ", "")
                    if a not in KEY_NAMES or b not in targets:
                        raise ValueError("unknown key in '%s'" % ch)
                    mapping[KEY_NAMES[a]] = targets[b]
            kb.set_keymap(mapping)
            save_keymap(mapping)
        print("Dry run, nothing sent." if args.dry_run else "Done.")
    except (RuntimeError, ValueError, OSError) as e:
        print("Error: %s" % e, file=sys.stderr)
        return 1
    finally:
        kb.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
