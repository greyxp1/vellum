# Examples

## Start with the arrow tool and a frozen screen

```toml
default_tool = "arrow"
freeze_on_activate = true
```

## Pause at favorite pen sizes

```toml
[tools.pen]
size = 4
steps.size = 2
stops.size = [8, 16, 32]
```

## Self-erasing presentation strokes

```toml
[presentation]
hold_ms = 1500
pen_effect = "erase"
erase_ms = 500
```

## Highlighter tool

```toml
tool_wheel = ["pen", "line", "arrow", "highlighter", "triangle", "rectangle", "ellipse", "select", "text"]

[tools.highlighter]
type = "pen"
icon = "marker"
color = "#EED14D"
size = 20
opacity = 0.4
```
