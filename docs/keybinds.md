# Keybinds

Override any binding in `config.toml` using XKB key names or mouse button names:

```toml
[keybinds]
clear = ["Ctrl+Shift+Delete"]
toggle_freeze = [] # unbind
```

## `[keybinds]`

### Drawing

| Action | Default |
| --- | --- |
| `draw` | <kbd>MouseLeft</kbd> |
| `open_picker` | <kbd>MouseRight</kbd> (opens the tool wheel) |
| `erase` | <kbd>MouseMiddle</kbd> (hold to erase, click to toggle) |
| `toggle_eraser` | Unbound |
| `toggle_fill` | <kbd>f</kbd> |
| `cycle_shadow` | <kbd>s</kbd> |
| `toggle_global` | <kbd>g</kbd> |

`toggle_global` moves selected drawings (or new drawings when nothing is selected) between the current workspace and all workspaces.

### Overlay

| Action | Default |
| --- | --- |
| `toggle_whiteboard` | <kbd>w</kbd> |
| `toggle_presentation` | <kbd>p</kbd> |
| `toggle_freeze` | <kbd>space</kbd> |

### Editing

| Action | Default |
| --- | --- |
| `undo` | <kbd>Ctrl</kbd>+<kbd>z</kbd>, <kbd>MouseBack</kbd> |
| `redo` | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>z</kbd>, <kbd>Ctrl</kbd>+<kbd>y</kbd>, <kbd>MouseForward</kbd> |
| `select_all` | <kbd>Ctrl</kbd>+<kbd>a</kbd> |
| `copy` | <kbd>Ctrl</kbd>+<kbd>c</kbd> |
| `cut` | <kbd>Ctrl</kbd>+<kbd>x</kbd> |
| `paste` | <kbd>Ctrl</kbd>+<kbd>v</kbd> |
| `delete` | <kbd>Delete</kbd>, <kbd>BackSpace</kbd> |
| `cancel` | <kbd>Escape</kbd> |
| `clear` | <kbd>Ctrl</kbd>+<kbd>Delete</kbd> |

### Ordering

| Action | Default |
| --- | --- |
| `bring_forward` | <kbd>bracketright</kbd> |
| `send_backward` | <kbd>bracketleft</kbd> |
| `bring_to_front` | <kbd>Shift</kbd>+<kbd>bracketright</kbd> |
| `send_to_back` | <kbd>Shift</kbd>+<kbd>bracketleft</kbd> |

## `[text_keybinds]`

| Action | Default |
| --- | --- |
| `undo` | <kbd>Ctrl</kbd>+<kbd>z</kbd> |
| `redo` | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>z</kbd>, <kbd>Ctrl</kbd>+<kbd>y</kbd> |
| `select_all` | <kbd>Ctrl</kbd>+<kbd>a</kbd> |
| `delete` | <kbd>Delete</kbd> |
| `cancel` | <kbd>Escape</kbd> |
| `copy` | <kbd>Ctrl</kbd>+<kbd>c</kbd> |
| `cut` | <kbd>Ctrl</kbd>+<kbd>x</kbd> |
| `paste` | <kbd>Ctrl</kbd>+<kbd>v</kbd> |
| `backspace` | <kbd>BackSpace</kbd> |
| `backspace_word` | <kbd>Ctrl</kbd>+<kbd>BackSpace</kbd> |
| `commit_text` | <kbd>Return</kbd>, <kbd>KP_Enter</kbd> |
| `newline` | <kbd>Shift</kbd>+<kbd>Return</kbd>, <kbd>Shift</kbd>+<kbd>KP_Enter</kbd> |
| `left` / `right` / `up` / `down` | <kbd>Left</kbd> / <kbd>Right</kbd> / <kbd>Up</kbd> / <kbd>Down</kbd> |
| `word_left` / `word_right` | <kbd>Ctrl</kbd>+<kbd>Left</kbd> / <kbd>Ctrl</kbd>+<kbd>Right</kbd> |
| `home` / `end` | <kbd>Home</kbd> / <kbd>End</kbd> |
| `text_start` / `text_end` | <kbd>Ctrl</kbd>+<kbd>Home</kbd> / <kbd>Ctrl</kbd>+<kbd>End</kbd> |
