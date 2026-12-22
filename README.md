# panel

A status bar for Wayland compositors, written in Rust with no GTK or Qt. It is configured
like waybar: a JSONC config and a GTK3-style CSS stylesheet. The status modules (battery,
weather, now playing, notifications, clock, network, Bluetooth, audio) are built in, so the
bar needs no helper scripts.

* Drawing: layer-shell surfaces via smithay-client-toolkit, rendered with tiny-skia,
  cosmic-text and resvg.
* Rendering uses the output's fractional scale (`wp_fractional_scale_v1`), not a rounded-up
  integer scale.
* The workspace and taskbar modules need [niri](https://github.com/YaLTeR/niri). Every other
  module works on any compositor with wlr-layer-shell.

Contents: [Running](#running) · [Configuration](#configuration) · [Modules](#modules) ·
[Styling](#styling) · [Signals](#signals-and-reloading) · [Migrating from waybar](#migrating-from-waybar)

## Running

```sh
cargo build --release
install -m755 target/release/panel ~/.local/bin/
panel --init    # writes the default config.jsonc and style.css to ~/.config/panel
```

Without a config, panel runs a built-in default ([`examples/default.jsonc`](examples/default.jsonc)
with [`examples/style.css`](examples/style.css)). `--init` only copies that default out for you to
edit, and it never overwrites existing files.

Start it from the compositor, e.g. in niri's `config.kdl`:

```kdl
spawn-at-startup "/home/you/.local/bin/panel"

// optional: blur behind the bar
layer-rule {
    match namespace="^panel$"
    background-effect {
        blur true
    }
}
```

```
panel [-c CONFIG] [-s STYLE] [-l LEVEL] [--process-name NAME]
panel --init | --check
panel --preview out.png [--preview-width 1920] [--preview-scale 2]
```

| Option | |
|---|---|
| `-c`, `--config` | Config file. Default: `~/.config/panel/config.jsonc` (or `config.json`, `config`). |
| `-s`, `--style` | Stylesheet. Default: `style.css` next to the config. |
| `-l`, `--log-level` | `trace`, `debug`, `info`, `warning`, `error`, `off`. Default `warning`; `RUST_LOG` also works. Logs go to stderr. |
| `--init` | Write the default config and style to `~/.config/panel` and exit. Existing files are left alone. |
| `--check` | Print problems in the config and style and exit, with status 1 if there are any. |
| `--process-name` | Name shown by `ps`/`pgrep`. Default `panel`. |
| `--preview` | Render the bar offscreen to a PNG and exit, without connecting to the compositor. niri, audio and Bluetooth state are sample data; other modules (battery, weather, clock, custom…) use live data. Also writes `<name>-tooltip.png`, `<name>-menu.png` and `<name>.tooltips.txt` (the text of every tooltip). Useful for checking a style change. |

Runtime requirements:

* a compositor with wlr-layer-shell;
* a D-Bus session bus;
* PulseAudio or pipewire-pulse (`libpulse`) for the audio modules, and `pactl` for volume
  changes;
* BlueZ, for `bluetooth`.

`network` reads netlink and sysfs directly. The taskbar's multi-select modifier reads key
state from `/dev/input`, so your user must be in the `input` group.

## Configuration

`~/.config/panel/config.jsonc` is JSON with `//` and `/* */` comments and trailing commas
allowed. The config is either one bar object or an array of them (one bar per entry, e.g. per
output). [`examples/config.jsonc`](examples/config.jsonc) and
[`examples/style.css`](examples/style.css) are a complete working setup.

panel checks the config every time it loads it. It reports problems such as JSON syntax errors,
unknown modules, misspelled settings (with a suggestion), invalid taskbar values, waybar settings
panel doesn't support, and stylesheets or `@import`s that can't be read. The problems appear in a
desktop notification, which panel updates on every save and closes once the config is clean.
If the file can't be parsed, the bar keeps running: it uses the previous config, or the built-in
default at startup. `panel --check` prints the same list.

| Key | Default | |
|---|---|---|
| `position` | `top` | `top` or `bottom` |
| `layer` | `bottom` | `background`, `bottom`, `top`, `overlay` |
| `height` | natural | Minimum height in logical pixels |
| `spacing` | `0` | Gap between modules |
| `margin`, `margin-top`, `margin-right`, `margin-bottom`, `margin-left` | `0` | Layer-shell margins |
| `exclusive` | `true` | Reserve space so windows don't overlap the bar |
| `output` | all | Output name or description, `"*"`, `"!name"` to exclude, or a list of these |
| `name` | | Extra CSS class on the bar window |
| `namespace` | `panel` | Layer-shell namespace, for compositor layer rules |
| `reload_style_on_change` | `false` | Reload `style.css` (and `@import`ed files) when saved |
| `modules-left`, `modules-center`, `modules-right` | | Module names, in order |

A module's settings live under its name. `name#id` creates another instance with its own
settings and adds `id` as a CSS class (e.g. `"wireplumber#microphone"`).

### Options for every module

| Key | |
|---|---|
| `format` | Text with Pango markup and `{placeholder}`s; each module lists its own. `{}` is the module's main value. Format specs such as `{:.1}` and `{:>3}` work. |
| `tooltip` | `false` disables the tooltip |
| `tooltip-format` | Tooltip text, with the same placeholders, for modules that support it |
| `on-click`, `on-click-middle`, `on-click-right`, `on-click-backward`, `on-click-forward` | Shell command run on press. `{x}`/`{y}` expand to the click position as a percentage. |
| `on-click-release`, `on-click-middle-release`, … | Run on release instead |
| `on-scroll-up`, `on-scroll-down`, `on-scroll-left`, `on-scroll-right` | Shell command per scroll step |
| `smooth-scrolling-threshold` | Touchpad scroll distance per step (default 0) |
| `reverse-scrolling` | Swap up and down |
| `format-alt` | Left click toggles between `format` and this |
| `states` | e.g. `{"warning": 30, "critical": 15}`: adds the class of the matching threshold |
| `cursor` | `true`/`"pointer"` for a hand cursor, `false`/`"default"` for the arrow. By default the hand shows when a click action is set. |

Commands run with `/bin/sh -c` in their own process group, so they outlive a bar restart.
`PANEL_OUTPUT_NAME` (and `WAYBAR_OUTPUT_NAME`) holds the bar's output name.

## Modules

### `clock`

| Key | Default | |
|---|---|---|
| `format` | `{:%H:%M}` | `{:...}` is a strftime pattern; `{}` is `%H:%M` |
| `tooltip-format` | none | Same syntax |
| `timezone` | system | IANA name, e.g. `America/New_York` |
| `interval` | `60` | Seconds; updates are aligned to the wall clock |
| `active-app-id` | none | Adds the `active` class while a niri window with this app id is open. Pair it with an `on-click` that opens a calendar, and the clock stays highlighted while the calendar is up. |

### `battery`

The capacity is coloured on a red (0%) → yellow (50%) → white (100%) gradient and drawn
bold on AC power. The tooltip shows:

* manufacturer and model, serial, technology and cycle count;
* temperature, when an ACPI thermal zone exists;
* charge state, power draw and time to full or empty;
* approximate panel brightness in nits, from the panel's EDID;
* refresh rate, from niri;
* battery health.

It updates on kernel power-supply and backlight events and on a timer, and is hidden
while there's no battery.

| Key | Default | |
|---|---|---|
| `format` | `<span weight='{weight}' foreground='{color}'>{capacity}% {icon}</span>` | Placeholders: `{capacity}`, `{icon}`, `{color}` (gradient hex), `{weight}` (`bold` on AC, `normal` otherwise), `{status}` |
| `format-icons` | | `{"charging": …, "plugged": …, "discharging": …}` |
| `bat`, `adapter` | auto | `power_supply` device names. By default the first battery is used, and AC counts as plugged in while any mains (or system USB) supply is online. |
| `interval` | `30` | Timer refresh in seconds |
| `signal` | none | `SIGRTMIN+N` forces a refresh |

Left click refreshes, unless `on-click` is set. Classes: the status in lower case with
hyphens (`charging`, `discharging`, `full`, `not-charging`), `plugged` on AC, and any
`states` match.

### `weather`

Current conditions and a five-day forecast from [OpenWeatherMap](https://openweathermap.org/api)
(a free API key works). The tooltip shows the city, temperature and description, a rain alert
for the next 15 hours, and a grid of daily highs and lows.

| Key | Default | |
|---|---|---|
| `location` | required | OpenWeatherMap query, e.g. `London,GB`. |
| `location-name` | `location` | Shown in the tooltip |
| `api-key` or `api-key-file` | required | The key, or a file containing it (keep that file `chmod 600`) |
| `units` | `metric` | `metric`, `imperial` or `standard` |
| `interval` | `3600` | Seconds between updates. A failed fetch retries after 5 s, then every minute. |
| `signal` | none | `SIGRTMIN+N` forces a refresh, e.g. from a screen locker's unlock hook |
| `format` | `{temp}° {icon} ` | Placeholders: `{temp}`, `{icon}` |
| `format-icons` | Nerd Font glyphs | Keyed by OpenWeatherMap condition (`Clear`, `Clouds`, `Rain`, `Snow`, `Drizzle`, `Thunderstorm`, `Mist`, …), plus `default` |

Left click refreshes, unless `on-click` is set. The label has the `weather` class.

### `mpris`

What's playing, read from MPRIS over D-Bus. Hidden unless the player is playing or paused.

| Key | Default | |
|---|---|---|
| `player` | the one playing | Bus name suffix, e.g. `music_tui` for `org.mpris.MediaPlayer2.music_tui`. playerctld is skipped. |
| `format` | `{}` | `{}` is `artist - title` (the title falls back to the album), cut to `max-length` with `…`. Also `{artist}`, `{title}`, `{album}`, `{status}`, `{player}`. |
| `max-length` | none | In characters |
| `tooltip-format` | `artist - title` | |
| `focus-app-id` | none | Left click focuses the niri window with this app id |

Classes: `playing` or `paused`, and the player name.

### `notifications`

State of notification-daemon, read over
D-Bus (`org.notificationdaemon.Control`). Hidden while the daemon isn't running. Left click
toggles the notification centre and right click toggles do-not-disturb, unless `on-click` or
`on-click-right` is set.

| Key | Default | |
|---|---|---|
| `format` | `{icon}` | Placeholders: `{icon}`, `{count}` (empty when zero), `{alt}` |
| `format-icons` | | Keyed by `notification`, `none`, `dnd-notification`, `dnd-none` |

Classes: the `alt` value, plus `cc-open` while the centre is open.

### `launcher`

A button that starts an app launcher and shows whether it is open.

| Key | Default | |
|---|---|---|
| `format` | | The button text, usually an icon |
| `on-click` | | The launcher command |
| `state-file` | none | File watched with inotify |
| `active-when` | `visible` | The button has the `active` class while `state-file` contains this line, and `inactive` otherwise |

### `niri/workspaces`

One button per workspace. By default each shows a pie icon for how many windows the
workspace holds.

* Click focuses the workspace.
* Drag a button to reorder workspaces.
* Holding a drag-and-drop over a button switches to that workspace.

| Key | Default | |
|---|---|---|
| `show_empty_workspace` | `true` | |
| `icon_size` | font size | Pie size as a Pango size, e.g. `"130%"` |
| `ignore_rules` | `[]` | `[{"app_id": …}, {"title": …}]`: windows that don't count |
| `format` | the icon | Placeholders: `{icon}`, `{value}` (name or index), `{name}`, `{index}`, `{output}` |
| `format-icons` | | Replace the pie. Keyed by workspace name or index, `focused`, `active`, `urgent`, `empty`, `default`. |
| `all_outputs` | `false` | Show workspaces from every output, not just the bar's |
| `current_only` | `false` | Show only the active workspace |
| `drag_hover_focus`, `drag_hover_focus_delay` | `true`, `500` | |
| `disable_click` | `false` | |

Buttons are `button#niri-workspace-<value>.workspace-button`. Classes: `focused`, `active`,
`urgent`, `empty`, `current_output`, `dragging`, `drag-over`.

### `niri/window-buttons`

A taskbar for niri windows. Features:

* app icons, and titles that fade out or get an ellipsis when they don't fit;
* per-button click actions and context menus;
* Ctrl-click multi-select, with its own menu;
* drag to reorder windows;
* an audio indicator on windows playing sound;
* urgency when an app sends a notification.

| Key | Default | |
|---|---|---|
| `only_current_workspace` | `false` | |
| `show_all_outputs` | `false` | Default: only windows on the bar's output |
| `show_window_titles` | `false` | |
| `icon_size`, `icon_spacing` | `24`, `6` | Pixels |
| `min_button_width`, `max_button_width` | `150`, `235` | |
| `max_taskbar_width` | `1200` | |
| `max_taskbar_width_per_output` | | `{"<output name>": width}` |
| `dimensions_per_output` | | `{"<output name>": {"min_button_width", "max_button_width", "max_taskbar_width", "fill_available_width"}}` |
| `fill_available_width` | `false` | Let the taskbar shrink to fit its buttons instead of always taking `max_taskbar_width` |
| `proportional_button_width` | `false` | Size each button by its window's width relative to the output, between the min and max button widths |
| `button_alignment` | `left` | `left`, `center`, `right` |
| `title_fade` | `none` | `left` or `right` fades that edge; `none` uses an ellipsis |
| `title_fade_width` | `22` | |
| `truncate_titles` | `true` | |
| `allow_title_linebreaks` | `false` | |
| `show_tooltip`, `tooltip_delay` | `true`, `300` | |
| `scroll_arrow_left`, `scroll_arrow_right` | `◀`, `▶` | Shown when the buttons overflow |
| `click_actions` | | Keys: `left_click_focused`, `left_click_unfocused`, `double_click`, `middle_click_focused`, `middle_click_unfocused`, `right_click_focused`, `right_click_unfocused`, `scroll_up`, `scroll_down`. Values: an action name, `"menu"`, or `{"command": "…"}`. |
| `left_click_focus_on_press` | `false` | Focus on press instead of release |
| `context_menu` | | `[{"label": …, "action": …}]` or `[{"label": …, "command": …}]` |
| `multi_select_modifier` | `ctrl` | |
| `multi_select_menu` | | Items use the actions `close-windows`, `move-to-workspace-up`, `move-to-workspace-down` |
| `drag_hover_focus`, `drag_hover_focus_delay` | `true`, `500` | |
| `audio_indicator` | | `{"enabled", "playing_icon", "muted_icon", "clickable"}`. Clicking toggles mute for that window's audio. |
| `notifications` | | `{"enabled", "use_desktop_entry", "use_fuzzy_matching", "map_app_ids"}`: marks a window urgent when its app sends a notification |
| `ignore_rules` | | A list of rules; each matches on `app_id`, `title`, `title_regex`, `title_contains` or `workspace` (niri's workspace id, not its index) |
| `toggle_title_rules` | | Windows whose title starts hidden |
| `apps` | | `{"<app_id>": [{"match": "<regex>", "class": "…"}]}`: adds the class when the title matches |

Actions are niri's actions in kebab case, plus a few of the taskbar's own. Common ones:

| Group | Actions |
|---|---|
| Window state | `focus-window`, `close-window`, `fullscreen-window`, `toggle-windowed-fullscreen`, `toggle-window-floating` |
| Size and position | `maximize-column`, `maximize-window-to-edges`, `center-column`, `center-window`, `switch-preset-column-width` |
| Columns | `consume-window-into-column`, `expel-window-from-column`, `toggle-column-tabbed-display`, `move-column-left`, `move-column-right` |
| Moving | `move-window-to-workspace-up`, `move-window-to-workspace-down`, `move-window-to-monitor-left`, `move-window-to-monitor-right`, `move-window-to-monitor-up`, `move-window-to-monitor-down` |
| Taskbar | `toggle-title`, `none` |

Button classes: `focused`, `urgent`, `selected` (multi-select) and `drag-over`, plus any
classes from `apps`.

### `bluetooth`

The same options as waybar's module.

* **Controller:** `controller` (adapter name such as `hci0`, or its alias), `controller-alias`.
* **Formats:** `format-on`, `format-off`, `format-disabled`, `format-connected`,
  `format-connected-battery`, `format-no-controller`, each with a matching `tooltip-format-*`
  key.
* **Device list:** `tooltip-format-enumerate-connected`, inserted where `{device_enumerate}`
  appears.
* **Placeholders:** `{status}`, `{num_connections}`, `{controller_alias}`,
  `{controller_address}`, `{device_alias}`, `{device_address}`,
  `{device_battery_percentage}`.

Classes: the status (`on`, `off`, `connected`, `disabled`, `no-controller`). Hidden
without a controller, unless `format-no-controller` is set.

### `network`

The same options as waybar's module.

* **Options:** `interface` (may contain `*`, e.g. `wlp*`), `interval`.
* **Formats:** `format-wifi`, `format-ethernet`, `format-linked`, `format-disconnected`,
  `format-disabled`, each with a matching `tooltip-format-*` key.
* **Connection placeholders:** `{ifname}`, `{ipaddr}`, `{gwaddr}`, `{netmask}`, `{cidr}`,
  `{linkSpeed}`.
* **Wi-Fi placeholders:** `{essid}`, `{bssid}`, `{signalStrength}`, `{signaldBm}`,
  `{frequency}`, and `{icon}`, picked from `format-icons` by signal strength.
* **Bandwidth placeholders:** `{bandwidthUpBits}`, `{bandwidthDownBits}` and
  `{bandwidthTotalBits}`, each also available as `…Bytes` and `…Octets`.

Classes: the state (`wifi`, `ethernet`, `linked`, `disconnected`, `disabled`). Hidden on
machines without a network adapter.

### `wireplumber` / `pulseaudio`

Shows the default sink, or the default source when `"node-type": "Audio/Source"` is set.
Hidden while there's no such device: the server's dummy output and an output's monitor
don't count.

| Key | Default | |
|---|---|---|
| `format`, `format-muted`, `format-bluetooth` | | Placeholders: `{volume}`, `{icon}`, `{node_name}` |
| `format-icons` | | A list picked by volume, or an object keyed, as in waybar, by node name (optionally `<name>-muted`) or port (`headphone`, `speaker`, `hdmi`, `headset`, `hands-free`, `portable`, `car`, `hifi`, `phone`, optionally `-muted`), with `default` |
| `scroll-step` | `1` | Scrolling changes the volume, unless `on-scroll-*` is set |
| `max-volume` | `100` | |

Classes: `muted`, `bluetooth`.

### `custom/<name>`

Shows a command's output, as in waybar.

| Key | |
|---|---|
| `exec`, `exec-if` | The command, and an optional condition to run it |
| `interval` | Seconds between runs, or `"once"` |
| `restart-interval` | Restart delay for a command that exits |
| `signal` | Rerun on `SIGRTMIN+N` |
| `exec-on-event` | Rerun after a click or scroll |
| `return-type` | `"json"` reads `text`, `alt`, `tooltip`, `class` and `percentage` |
| `escape`, `hide-empty-text`, `format-icons` | |

Without `exec`, the module shows `format` as static text, which is handy for spacers.

## Styling

`style.css` is GTK3 CSS. Supported features:

* selectors with pseudo-classes such as `:hover` and `:active`;
* `transition` and `@keyframes`;
* `box-shadow`, `text-shadow`, gradients, `border-radius` and `opacity`;
* `@define-color`, `@import` and `all: unset`.

The cascade is GTK's, lowest priority first:

1. The GTK theme: `gtk-theme-name` from `~/.config/gtk-3.0/settings.ini`, or `GTK_THEME`.
   `gtk-dark.css` is used when dark mode is preferred.
2. Module defaults.
3. `~/.config/gtk-3.0/gtk.css`.
4. panel's `style.css`.

The default font is `gtk-font-name`.

Node tree:

```
window#panel.<position>.<output>
└ box
  └ box.modules-left / box.modules-center / box.modules-right
    ├ widget > label#clock.module                  built-in modules: #clock, #battery, #weather,
    │                                               #mpris, #notifications, #launcher,
    │                                               #bluetooth, #network, #wireplumber
    ├ widget > box > label#custom-<name>.module    custom modules
    ├ widget > box > button.workspace-button > label
    └ widget > box > scrolledwindow > box.niri-window-buttons
        └ button > box > image, widget.audio-indicator > label, label
tooltip.background > box > label
window.popup > decoration > menu > menuitem > label     context menus
```

A `name#id` module also has `id` as a class, e.g. `#wireplumber.microphone`.

## Signals and reloading

| Signal | Effect |
|---|---|
| `SIGRTMIN+N` | Refreshes every module with `"signal": N` (custom, battery, weather) |
| `SIGUSR1` | Hides or shows the bar |
| `SIGUSR2` | Reloads the config and the style |
| `SIGINT`, `SIGTERM` | Exits and stops module commands |

For example, `pkill -RTMIN+11 panel`. Saving the config reloads it. Saving the style reloads
it when `reload_style_on_change` is on.

## Migrating from waybar

panel reads waybar configs, so most setups need only these changes:

* Move the config to `~/.config/panel/config.jsonc` and the style to
  `~/.config/panel/style.css`. If `~/.config/panel` has no config, panel falls back to
  `~/.config/waybar`.
* In CSS, `window#waybar` becomes `window#panel`. In compositor layer rules, the namespace
  `waybar` becomes `panel`.
* `pkill -RTMIN+N waybar` becomes `pkill -RTMIN+N panel`. Alternatively, run panel with
  `--process-name waybar`.
* `cffi/niri_workspaces` and `cffi/niri_window_buttons` are built in as `niri/workspaces` and
  `niri/window-buttons`. The old names still work, and `module_path` is ignored.
* Scripts can usually be replaced by built-in modules:

  | Was | Now | CSS id |
  |---|---|---|
  | battery script, plus a upower or udev hook that signals the bar | `battery` | `#battery` |
  | weather script | `weather` | `#weather` |
  | `playerctl` script and a D-Bus watcher that signals the bar | `mpris` | `#mpris` |
  | `notification-daemon waybar` | `notifications` | `#notifications` |
  | clock script and a calendar lock file | `clock` with `active-app-id` | `#clock` |
  | lock-file check, plus a signal from the launcher | `launcher` with `state-file` | `#launcher` |

Not implemented yet:

* the system tray;
* waybar's other modules (cpu, memory, sway and hyprland modules, …);
* wrapping tooltips at 70 characters;
* a drag icon when reordering workspaces.
