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

Tests: `python -m unittest discover -s tools/side-buttons`.
