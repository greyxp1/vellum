# Modes

Vellum has three modes: `[desktop]`, `[whiteboard]`, and `[image]` (`vellum edit <image>`).

`[whiteboard]` also has a `background` option (opaque CSS color, default `"#EBEBEB"`).

```toml
[whiteboard]
background = "#222"
color = "white"
font = "monospace"

[whiteboard.tools.pen]
size = 12

[image]
tool_wheel = ["arrow", "rectangle", "text", "select"]
```
