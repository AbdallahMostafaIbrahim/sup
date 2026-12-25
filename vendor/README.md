# Vendored crates

## i-slint-backend-winit 1.19.1

Slint's window crate, copied from crates.io without its tests. It keeps its own licenses, in `i-slint-backend-winit/LICENSES`. Every change carries a comment that starts with `Sup:`. All of them apply to macOS only.

- `renderer/skia.rs`: a window that nobody sees frees its GPU memory. The next frame uploads it again.
- `winitwindowadapter.rs` and `frame_throttle/apple_display_link.rs`: a covered window stops drawing until macOS says it shows again. Before, it tried again at the display's rate.

When Slint updates, copy the new version and apply the same changes, or drop this folder if Slint has them.
