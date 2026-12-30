# Vendored crates

## i-slint-backend-winit 1.19.1

Slint's window crate, copied from crates.io without its tests. It keeps its own licenses, in `i-slint-backend-winit/LICENSES`. Every change carries a comment that starts with `Sup:`.

- `winitwindowadapter.rs`, on every system: with a layout such as Arabic or Russian, Ctrl or Command shortcuts use the letter a US keyboard has on that key. Before, Ctrl+C arrived as the Arabic letter and nothing copied. With Shift, the letter the key types without it decides.
- `renderer/skia.rs`, macOS only: a window that nobody sees frees its GPU memory. The next frame uploads it again.
- `winitwindowadapter.rs` and `frame_throttle/apple_display_link.rs`, macOS only: a covered window stops drawing until macOS says it shows again. Before, it tried again at the display's rate.
- `winitwindowadapter.rs`, macOS only: a window with a requested position moves there before it shows. AppKit creates it on a screen otherwise. Only screenshot runs ask for one, to stay out of sight.

When Slint updates, copy the new version and apply the same changes, or drop this folder if Slint has them.
