# Python version

`rk61ctl.py` is the original single-file version of RK61 Keyboard. It needs only Python 3
(standard library):

```sh
python3 rk61ctl.py            # open the app window
python3 rk61ctl.py --help     # command line
```

The Rust app in the main folder is the recommended version. It adds per-game profiles, per-key
colours and idle dimming. The Python version keeps its settings in the older
`~/.config/rk61-lighting/profiles.json`; the Rust app imports that file the first time it runs.
