# Configuration

Config file: `~/.config/vellum/config.toml` (reloads automatically on save).

Settings at the top of the file apply everywhere. Override them for a specific [tool](./tools.md), [mode](./modes.md), or both:

```toml
# Global defaults
size = 5
color = "red"

# Only the pen
[tools.pen]
size = 8

# Only on the whiteboard
[whiteboard]
background = "#222"
color = "white"

# Only the pen, only on the whiteboard
[whiteboard.tools.pen]
size = 12
```

## Drawing

Works globally, per [mode](./modes.md), or per [tool](./tools.md).

| Option | Default | Description |
| --- | --- | --- |
| `size` | `5` (`3` rectangle, `16` text, `10` eraser) | Stroke size in pixels (set text and eraser under [Tools](./tools.md)) |
| `color` | First in `palette` | Starting [CSS color](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Values/color_value#syntax) |
| `opacity` | From `color` | Opacity (`0.05`–`1`), overrides color alpha |
| `roundness` | Per tool | Corner or stroke roundness (`0`–`1`) |
| `filled` | `false` | Fill shapes and add a text background |
| `shadow` | `"grouped"` | `"grouped"`, `"separate"`, or `"none"` |
| `cursor` | Per tool | Show the system mouse cursor |
| `font` | `"sans-serif"` | Font family string, or a `[font]` section |

You can set `font = "sans-serif"` directly, or use a `[font]` section for more control:

```toml
[font]
family = "sans-serif"   # CSS font-family list
weight = 400            # 1–1000
style = "normal"        # "normal", "italic", or "oblique"
features = { zero = 1 } # OpenType tags (0 off, 1 on)
```

## Tools and palette

Works globally or per [mode](./modes.md).

| Option | Default | Description |
| --- | --- | --- |
| `default_tool` | `"pen"` | Tool selected at startup |
| `tool_wheel` | All except `eraser` | Tools in the wheel, 1–16 |
| `palette` | 8 colors | CSS colors in the wheel, 2–12 |

## Scroll tuning

Works globally, per [mode](./modes.md), or per [tool](./tools.md). To change size scrolling for `text` or `eraser`, set it under `[tools.text]` or `[tools.eraser]`.

| Option | Default | Description |
| --- | --- | --- |
| `size_range` | `{ min = 1, max = 100 }` | Size limits (`{ min = 8, max = 500 }` for text) |
| `steps` | `size = 1`, `opacity = 0.01`, `roundness = 0.01` | Scroll increment (`0.5` for text size) |
| `stops` | `size = []`, `opacity = []`, `roundness = []` | Pause points when scrolling |

## Behavior

Global only.

| Option | Default | Description |
| --- | --- | --- |
| `draw_on` | `"all"` | `"all"` monitors or `"current"` |
| `freeze_on_activate` | `false` | Freeze screen when starting |
| `remember_last_tool` | `true` | Remember last selected tool |
| `remember_tool_settings` | `true` | Remember size, color, and style |
| `annotations_visible` | `true` | Keep desktop drawings visible after exiting |
| `per_workspace_annotations` | `false` | Keep desktop drawings on their workspace |
| `clear_on_cancel` | `false` | Clear drawings when pressing Cancel |
| `feedback_ms` | `500` | On-screen indicator duration in ms (`0` hides) |

## Presentation mode

Global only, under `[presentation]`.

| Option | Default | Description |
| --- | --- | --- |
| `remember` | `true` | Keep presentation mode on between sessions |
| `hold_ms` | `3000` | Delay before fading out (ms) |
| `fade_ms` | `1000` | Fade duration (ms) |
| `pen_effect` | `"fade"` | `"fade"` or `"erase"` along stroke |
| `erase_ms` | `"drawn"` | Erase duration: `"drawn"` or ms |
| `erase_pace` | `"recorded"` | Erase speed: `"recorded"` or `"constant"` |
