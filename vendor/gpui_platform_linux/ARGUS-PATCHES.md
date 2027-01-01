# Argus patches

This directory vendors `gpui_platform_linux` 0.3.0 from crates.io under the included Apache 2.0 license.

Argus adds `PlatformWindow::set_layer_margin` in `src/linux/wayland/window.rs`. The desktop monitor uses it to move an anchored Wayland layer surface while dragging. It updates the four margins and commits the surface only when a layer surface exists. The corresponding GPUI trait and window methods live in `../gpui/src/platform.rs` and `../gpui/src/window.rs`.

For close-to-tray with live auxiliary windows, `set_tray_hidden` withdraws the main window and keeps the GPUI owner alive. Wayland pauses drawing after the null-buffer commit and waits for a new configure on restore. X11 uses UnmapWindow and MapWindow. The ordinary minimize action remains separate.
