# Microphone client design

A compact rectangular utility window, not a replacement for system audio settings.
Hierarchy: device, current capture state, one enable/disable action, actionable
error text. No controls that silently pair, route, take ownership or change codec.
The GUI is optional and presentation-only. The microphone stays usable when it
closes. Prefer neutral background with a restrained signal-orange action accent;
keep readable spacing and square control geometry. Diagnostics are secondary.
Existing upstream GUI styling is not changed by this work.

Headset modes and boolean settings use fixed-label selection buttons. The active
button reflects the last device report; sending a command does not select it
optimistically. Unknown settings have no selected button and an explicit label.
This also avoids stale selected-label repaint artifacts observed in Iced's
software-rendered dropdown during the private-display smoke test. The content
scrolls on smaller windows, while the main capture state remains near the top.
