# Snipline

A free, fast screenshot tool for Windows 11. Press **Win + Shift + S** and snip.

## Install

1. Download **[Snipline.exe](https://github.com/10xscales/snipline/releases/latest/download/Snipline.exe)**.
2. Double-click it. That's it.

If Windows says "Windows protected your PC", click **More info**, then **Run anyway** (the app isn't code-signed yet).

Snipline runs in the background and starts with Windows. To change settings or quit, open Snipline from the Start menu.
To update, download and double-click the new version. To uninstall, go to Settings > Apps > Snipline.

## What it does

- **Win + Shift + S** or **Ctrl + Shift + S** opens the snip in about 50 ms.
- Snip an area, a window, the full screen, a free-form shape, or copy text off the screen.
- Snips are copied to your clipboard and saved to Pictures\Snipline.
- Draw, highlight, add arrows and text, pixelate or black out private info, crop.
- Pin a snip on top of other windows.
- No account, no ads, no tracking, no internet access.

## Build from source

Needs Rust and the Windows SDK. `cargo build --release`, then run `target\release\snipline.exe --portable`
to try it without installing.

## License

MIT. See [LICENSE](LICENSE).
