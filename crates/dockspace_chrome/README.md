# `dockspace_chrome` (`v0.3.0`)

Opt-in pure-math horizontal tab strip (`SolvedTabStrip`) and overflow popup menu (`SolvedPopupMenu`) solver for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`).

- **Zero extra dependencies**: depends strictly on `dockspace`.
- **Designed for non-native tab bar frameworks**: used by [`integration/ratatui-demo`](../../integration/ratatui-demo) and custom WGPU/immediate-mode UIs that want exact tab overflow scrolling, close-button hit-testing, LTR/RTL mirroring, and overflow popup menus without bloating the core engine.
- **Native-chrome adapters skip it**: toolkits with native tab bars (such as `gpui_kit_dockspace` using `gpui-component`'s `TabBar`) do not need to depend on `dockspace_chrome`.
