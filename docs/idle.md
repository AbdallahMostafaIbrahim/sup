# Idle drawing

Animated stickers play only while someone can see them. See [idle.rs](../crates/sup-ui/src/idle.rs).

- A sticker plays while its row is inside the history's visible area. A row the list keeps just outside the viewport stays still.
- The viewer stops the stickers under it.
- Minimizing or closing to the tray stops them, and pauses a GIF in the viewer. Both resume when the window returns.
- Reduced motion keeps the first frame, as before.

A still sticker asks for no frames, so Slint stops drawing once nothing else moves.

## Measure it

```powershell
$env:SUP_IDLE = "idle.md"; $env:SUP_STAGE_DELAY = "6000"
cargo run --release --locked -- --mock
```

The script opens Mira's mock chat, which ends with an animated sticker, and runs each phase for 3 seconds. **Animating** draws one frame off screen at the end of the phase and asks Slint whether it used an animation. When it did, a shown window draws the next frame at once, at the display's refresh rate. **Frames per second** counts real draws. **CPU** is the whole process, user plus kernel time.

## Results

Measured on December 18, 2026, with the mock server and synthetic data. This run had no visible desktop: Skia could not create a surface, so nothing drew and the frame and CPU columns are near zero in every phase. Animating is the result that counts here. Run it on a real desktop for frame and CPU numbers.

| Phase | Animating | Window hidden | Frames per second | CPU ms per second |
|---|---|---|---|---|
| Sticker on screen | Yes | No | 0.0 | 10.4 |
| Sticker scrolled away | No | No | 0.0 | 5.2 |
| Viewer open, sticker scrolled away | No | No | 0.0 | 5.2 |
| Viewer closed | No | No | 0.0 | 5.2 |
| Back on screen | Yes | No | 0.0 | 5.2 |
| Viewer over the sticker | No | No | 0.0 | 5.2 |
| Window minimized | No | Yes | 0.0 | 0.0 |
| Window restored | Yes | No | 0.0 | 5.2 |

Windows reports process CPU time in steps of about 15.6 ms, so 5.2 ms per second is one step in 3 seconds.
