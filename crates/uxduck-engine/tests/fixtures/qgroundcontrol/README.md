# Plans QGroundControl saved

Each `.plan` was drawn and saved in QGroundControl 5.1.5 for these tests, on
2026-12-27. The `.sent.json` beside it is what QGroundControl then put on the
wire for an ArduPilot vehicle: every `MISSION_ITEM_INT`, home first, with
`null` for NaN.

What was sent is used, not what the vehicle held afterwards. ArduPilot changes
some values when it stores them, and 4.7.3 refuses three of these missions:
ArduPlane a camera command in `fixed-wing-landing-all-options`, and ArduCopter
command 196 in both structure scans.
