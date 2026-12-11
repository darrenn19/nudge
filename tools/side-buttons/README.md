# Side button positions

The mirror window draws the phone's real side buttons (volume, power) where
they are on the phone. Android can't tell an app where its buttons are, so
the phone works it out like this (`SideButtons.kt`), best first:

1. **The system's own data.** A phone with its fingerprint sensor in the
   power key keeps that sensor's place in its resources
   (`config_sfps_sensor_props`): the power key, exactly.
2. **The table** shipped in the app,
   `app/android/app/src/main/assets/side_buttons.json`, matched by device
   code (`Build.DEVICE`), else by model number prefix (`Build.MODEL`).
3. **The maker's usual layout**, for anything else.

## Adding a phone to the table

1. Get a straight-on render of the phone, front or back, upright, on a plain
   background or as a cut-out (no perspective, no shadow touching the
   sides). The maker's own press or store renders are best. Check the terms
   of where it came from.
2. Measure it:

   ```
   python tools/side-buttons/measure.py galaxy-s24-front.png --view front \
       --right volume,power --name "Galaxy S24" \
       --devices e1q,e1s --models SM-S921 --source "Samsung press render"
   ```

   It prints each bump it found (edge, from - to as shares of the body's
   height) and, with labels, the table entry. Labels go top down per edge,
   as seen from the front (`--view back` swaps a back render's sides). A
   volume rocker is one bump: `volume`.
3. Open `galaxy-s24-front.marked.png` and check the red boxes sit on the
   buttons and the blue lines on the body's top and bottom.
4. Add the entry to `side_buttons.json`. Device codes: `adb shell getprop
   ro.product.device`, or the model's page on a device database.

## Where renders come from

- **Samsung:** the US newsroom's public media list, `find_renders.py`
  (e.g. `python tools/side-buttons/find_renders.py https://news.samsung.com/us front back`).
  Most are composites, the back on the left and the front on the right:
  crop each half and measure both (`--view back` for the left one); they
  should agree within ~0.01. The global and UK newsrooms refuse the listing.
- **Google, others:** not found yet. The Google Store shows lifestyle shots,
  not straight-on renders; GSMArena refuses downloads.

## Things to know

- **Flush keys.** A fingerprint power key (Galaxy A12, A13, A23, A32, A03s)
  hardly stands proud. Its ends show as two small notches (the edge dips
  1-2 px): `measure.py` reports the stretch between them as a key marked
  "flush" (orange in the marked image). Check those by eye: a cut-off
  composite's edge, or a recessed stretch, can look the same.
- **Key Island** (Galaxy A35, A55 and later A models): both keys sit on a
  raised stretch of the frame, found as one long bump. The keys stand ~2 px
  proud of it: measure those, not the island.
- **The S24 entry disagrees with Samsung's render.** It was set by eye on the
  mirror window ("confirmed" 2026-11-28): volume 0.215-0.385, power
  0.425-0.51. Samsung's render, both views: volume 0.182-0.318, power
  0.383-0.457 (5-7 mm higher). Every other entry is measured from renders.
  Hold the phone next to the window to settle which is right; if the render
  is, update the S24 entry and the Samsung fallback in `SideButtons.kt`.

Tests: `python -m unittest discover -s tools/side-buttons`.
