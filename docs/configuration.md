# Configuration

Config file: `~/.config/vellum/config.toml` (reloads automatically on save).

Settings at the top of the file apply everywhere. Override them per canvas (`desktop`, `whiteboard`, `image`), per [tool](./tools.md), or both:

```toml
size = 5
color = "red"

[whiteboard]
background = "#222"
color = "white"

[tools.pen]
size = 8

[whiteboard.tools.pen]
size = 12
```

More specific settings win: top-level → `[<canvas>]` → `[tools.<name>]` → `[<canvas>.tools.<name>]`.

- **Drawing** and **Scroll tuning**: global, per canvas, or per tool (`text` and `eraser` ignore general `size` settings)
- **Tools and palette**: global or per canvas
- **Behavior**, **Presentation**, and **Keybinds**: global only
- **`[whiteboard]`**: also supports `background` (opaque [CSS color](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Values/color_value#syntax), default `"#EBEBEB"`)

## Drawing

| Option | Default | Description |
| --- | --- | --- |
| `size` | Per tool | Stroke size in pixels |
| `color` | First in `palette` | Starting [CSS color](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Values/color_value#syntax) |
| `opacity` | From `color` | Opacity (`0.05`–`1`), overrides color alpha |
| `roundness` | Per tool | Corner or stroke roundness (`0`–`1`) |
| `filled` | `false` | Fill shapes and add a text background |
| `shadow` | `"grouped"` | `"grouped"`, `"separate"`, or `"none"` |
| `cursor` | Per tool | Show the system mouse cursor |
| `font` | `"sans-serif"` | Font family string, or a `[font]` section |

```toml
[font]
family = "sans-serif"   # CSS font-family list
weight = 400            # 1–1000
style = "normal"        # "normal", "italic", or "oblique"
features = { zero = 1 } # OpenType tags (0 off, 1 on)
```

## Tools and palette

| Option | Default | Description |
| --- | --- | --- |
| `default_tool` | `"pen"` | Initial tool |
| `tool_wheel` | All except `eraser` | Tools in the wheel, 1–16 |
| `palette` | 8 colors | CSS colors in the wheel, 2–12 |

## Scroll tuning

| Option | Default | Description |
| --- | --- | --- |
| `size_range` | `{ min = 1, max = 100 }` | Size limits (`{ min = 8, max = 500 }` for text) |
| `steps` | `size = 1`, `opacity = 0.01`, `roundness = 0.01` | Scroll increment (`0.5` for text size) |
| `stops` | `size = []`, `opacity = []`, `roundness = []` | Pause points when scrolling |

```toml
[tools.pen]
size = 4
steps.size = 2
stops.size = [8, 16, 32]
```

## Behavior

| Option | Default | Description |
| --- | --- | --- |
| `draw_on` | `"all"` | `"all"` monitors or `"current"` |
| `freeze_on_activate` | `false` | Freeze desktop when the overlay opens |
| `remember_last_tool` | `true` | Remember last selected tool when the overlay reopens |
| `remember_tool_settings` | `true` | Remember size, color, and style when the overlay reopens |
| `annotations_visible` | `true` | Keep desktop drawings visible when the overlay closes |
| `per_workspace_annotations` | `false` | Keep desktop drawings on their workspace |
| `clear_on_cancel` | `false` | Clear drawings when Cancel closes the overlay |
| `feedback_ms` | `500` | On-screen indicator duration in ms (`0` hides) |

## Presentation

Press <kbd>p</kbd> to make new desktop and whiteboard drawings disappear automatically. Configured under `[presentation]`.

| Option | Default | Description |
| --- | --- | --- |
| `remember` | `true` | Keep presentation enabled when the overlay reopens |
| `hold_ms` | `3000` | Delay before fading out (ms) |
| `fade_ms` | `1000` | Fade duration (ms) |
| `pen_effect` | `"fade"` | `"fade"` or `"erase"` along pen strokes (other tools fade) |
| `erase_ms` | `"drawn"` | Erase duration: `"drawn"` or ms (with `pen_effect = "erase"`) |
| `erase_pace` | `"recorded"` | Erase speed: `"recorded"` or `"constant"` (with `pen_effect = "erase"`) |

```toml
[presentation]
hold_ms = 1500
pen_effect = "erase"
erase_ms = 500
```
