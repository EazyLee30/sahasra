# Keyboard chords in Chromium

`sahasra act <hand> key <key>` sends a key press to the currently focused element. Use `+` to join modifiers and the final key. Named keys and aliases are case-insensitive.

```sh
sahasra act h1 key Shift+Tab  # Move focus backward
sahasra act h1 key Cmd+a      # Select all in the focused field on macOS
sahasra act h1 key Control+a  # Select all in the focused field on Linux or Windows
sahasra act h1 key Esc
```

`Cmd`, `Command`, `Meta`, `Super`, and `Win` send Meta. `Ctrl` and `Control` send Control on every platform. `Alt` and `Option` send Alt. Each modifier may appear once in a chord.

Common names include `Enter` (`Return`), `Escape` (`Esc`), `Tab`, `Backspace`, `Delete` (`Del`), `Insert` (`Ins`), `Home`, `End`, `PageUp` (`PgUp`), `PageDown` (`PgDn`), the arrow keys (`Left`, `Right`, `Up`, `Down`), `Space` (`Spacebar`), and `F1` through `F24`. Use `Plus` for `+` within a chord, as in `Ctrl+Plus`. A single printable character also works as a key.

Unknown names and malformed chords return an error before sending keyboard events. Use `sahasra act <hand> type <handle> <text>` for text entry. Chords operate on the page through CDP, so browser-window and operating-system shortcuts depend on the browser and its environment.

## Static forms

Native HTTP Eco accepts `Enter` or `Return` to apply a static form’s Enter behavior. Other keys and chords require Full Chromium. See [form actions](browser-form-actions.md#native-http-eco) for static editing options.
