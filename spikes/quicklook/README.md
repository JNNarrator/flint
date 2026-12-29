# Quick Look spike

验证：GPUI 0.3 进程里能否调起 macOS 原生 `QLPreviewPanel`。

结果：可以。`Spike.swift` 是最小验证程序 —— 设好 `QLPreviewPanelDataSource` 后
`shared()` / `makeKeyAndOrderFront` 正常显示（图片、文本、PDF 都行），Esc 由面板
自己关闭。

正式实现没有走 Rust 的 `objc2-quick-look-ui` 绑定（它的 `define_class!` 对
`ProtocolObject<dyn QLPreviewItem>` 返回类型有编码问题），而是在
`crates/flint-ui/src/quicklook_bridge.m` 写了一个极小的 Objective-C 桥
（`flint_quicklook_open / close / is_open`），Rust 侧通过 `extern "C"` 调。
