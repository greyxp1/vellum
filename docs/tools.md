# Tools

Configure any tool under `[tools.<name>]` with [Drawing](./configuration.md#drawing) or [Scroll tuning](./configuration.md#scroll-tuning) options.

| Tool | Size | Roundness | Cursor |
| --- | --- | --- | --- |
| `pen` | `5` | `1` | Off |
| `line` | `5` | `0.5` | On |
| `arrow` | `5` | `0.25` | Off |
| `triangle` | `5` | `0` | On |
| `rectangle` | `3` | `0` | On |
| `ellipse` | `5` | | On |
| `text` | `16` | `0.1` | On |
| `eraser` | `10` | | Off |
| `select` | | | On |

## Custom tools

Define a custom tool under `[tools.<name>]` by setting `type` to any built-in tool, then add it to `tool_wheel`:

```toml
tool_wheel = ["pen", "line", "arrow", "highlighter", "triangle", "rectangle", "ellipse", "select", "text"]

[tools.highlighter]
type = "pen"
icon = "marker"
color = "#EED14D"
size = 20
opacity = 0.4
```

`icon` can be any built-in tool name, `"marker"`, or `{ svg = "path/to/icon.svg" }` (relative paths resolve from the config directory).
