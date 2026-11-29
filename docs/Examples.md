## Common defaults

```toml
default_tool = "arrow"
freeze_on_activate = true
```

## Add a highlighter tool

```toml
tool_wheel = ["pen", "line", "arrow", "highlighter", "rectangle", "ellipse", "select", "text"]

[tools.highlighter]
primitive = "pen"
icon = "marker"
size = 20
opacity = 0.4
roundness = 1
cursor.visible = false
```

## Pen size stops

```toml
[tools.pen]
primitive = "pen"
size = 4
steps.size = 2
stops.size = [8, 16, 32]
```

## Self-erasing pen strokes

```toml
[presentation]
hold_ms = 1500
pen_effect = "erase"
erase_duration_ms = 500
```

## Rebind clear annotations

```toml
[keybinds]
clear = ["Ctrl+Shift+Delete"]
```
