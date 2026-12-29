# The Linux dock

Turn on **Settings → Dock → Dock** to start the dock now and at sign-in.
It starts off. Turning it off closes the dock and removes its own autostart
entry. Your usual desktop panel and file manager startup preference stay in place.

To try the dock once, run `rustyfiles --dock`. Right-click an empty part of
an island and choose **Exit** to close rustyfiles and the dock. Turn off
the switch in Settings to stop future starts.

## Using the dock

- Open Start for installed applications. Type a name and press Enter to launch it.
- Right-click an app to pin or unpin it. Click a running app to switch to its
  window or minimize it. Middle-click to start another window where the app
  supports one. Hover to choose or close a window by title.
- Apps marked `NoDisplay=true` stay out of Start. The dock still uses their
  desktop entries for running windows, icons, pins and launching another
  window. Without a matching entry it looks for an icon named after the
  Wayland app ID or X11 window class. An icon alone cannot launch an app.
- Drop files on an app to open them with it. The dock uses its desktop entry.
- Click the clock for the calendar. Click the sound, network or battery
  indicator for the control centre. The available controls depend on your
  desktop. Sound uses PipeWire (`wpctl`) or PulseAudio (`pactl`). Brightness
  follows GNOME's laptop backlight or the displays reported by PowerDevil on
  Plasma 6. Turn off external monitor brightness in Dock settings to use only
  the built-in screen on Plasma.
- The control centre shows playing or paused MPRIS players. Click the player
  name to switch sources. The player decides which controls are available.
- Choose which monitors show the dock, its edge and whether maximized
  windows should leave room for it. When your desktop already has a panel
  at the bottom, try the right edge.
- You can keep pins, Start or the places on the main screen and show
  running apps on the screen with their window. Fullscreen windows hide
  the dock on their own screen. In Dock settings you can also choose
  when the dock gets smaller or hides and how quickly it reappears.

## Desktop support

| Session | Window list and placement |
| --- | --- |
| Plasma 6 on Wayland | Layer shell places the dock. A temporary KWin script reports windows, workspaces and monitor coordinates, including screens with different scales. |
| Sway and compatible Wayland desktops | Placement uses layer shell. Listing and switching windows needs `wlr-foreign-toplevel-management`. Sway ignores minimize requests. |
| GNOME Shell 48 on Wayland | The dock uses XWayland. Install the [optional GNOME extension](gnome/README.md) to list and control native Wayland windows. |
| X11 | The dock uses RandR monitors and EWMH work areas. Choose an outer screen edge when reserving room between adjacent monitors would cover a neighbour. |

On Plasma, GNOME with the extension, and X11, you can limit the list to
the current workspace. The wlroots protocol reports outputs and fullscreen
state but omits workspaces and ordinary window coordinates. The dock cannot
detect overlap with an ordinary window there.

A desktop that exposes no window list can still launch pinned applications.
The dock stores its own pins in `dock-pins.json` in your rustyfiles settings
folder. It reads desktop favourites when first creating that file.

## Trying a separate copy

Run these commands from the folder containing the executable.

```sh
export RUSTYFILES_CONFIG_DIR="$(mktemp -d)"
export RUSTYFILES_MULTI_INSTANCE=1
./rustyfiles --dock
```

The separate copy has its own pins and control socket. Changing its Dock
switch leaves your normal autostart entries alone. In a second terminal
use the same two environment variables to open its settings with
`./rustyfiles --settings=dock/dock`.
