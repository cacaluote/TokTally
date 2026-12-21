# Vendored Patches

## `rune-window`

Vendored from [anomalyco/rune](https://github.com/anomalyco/rune) (revision `43bdb657d22a0178ad648ecc3f6ded0abedfdf99`) and wired via `[patch."https://github.com/anomalyco/rune"]` in the workspace `Cargo.toml`.

### Why it is patched

On Windows, enumerating display video modes on every `WM_MOVE` message causes ~63 ms/event drag stutter when moving the application window. This minimal patch eliminates the redundant video-mode enumeration during window moves so dragging remains smooth at 60+ fps.

This crate retains its original upstream license from `anomalyco/rune`.
