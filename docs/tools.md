# Tools

Built-in tools: `pen`, `line`, `arrow`, `triangle`, `rectangle`, `ellipse`, `text`, `eraser`, `select`.

Customize any tool with `[tools.<name>]`:

```toml
[tools.pen]
size = 8
roundness = 0.5
```

## Custom tools

Set `type` to any built-in tool, then add its name to `tool_wheel`:

```toml
tool_wheel = ["pen", "line", "arrow", "highlighter", "triangle", "rectangle", "ellipse", "select", "text"]

[tools.highlighter]
type = "pen"
icon = "marker"
size = 20
opacity = 0.4
```

`icon` can be any built-in tool name, `"marker"`, or `{ svg = "path/to/icon.svg" }`.

## Defaults

| Tool | Size | Roundness | Cursor |
| --- | --- | --- | --- |
| `pen` | `5` | `1` | Off |
| `line` | `5` | `0.5` | On |
| `arrow` | `5` | `0.25` | Off |
| `triangle` | `5` | `0` | On |
| `rectangle` | `5` | `0.1` | On |
| `ellipse` | `5` | | On |
| `text` | `16` | `0.1` | On |
| `eraser` | `10` | | Off |
| `select` | | | On |
