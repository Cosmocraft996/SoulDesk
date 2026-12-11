# SoulDesk 的 Wry 本地补丁

源码来自 crates.io 的 `wry` 0.57.2 发布包，归档 SHA-256 为 `a490119196d02a51d0871df7b9119a1f3e46d75b7e90053a801454d5c6b3491c`。授权见同目录的 MIT 和 Apache-2.0 许可文件。

补丁位于 `src/webview2/mod.rs`。Windows 侧边面板先提交消息桥脚本注册，再注册消息接收和自定义协议处理器，随后等待脚本注册完成。后续初始化脚本及首次导航依赖这个确认。Tauri 运行时传入的宿主窗口标签 `panel` 用于限定补丁范围。

隔离验收可设置 `SOULDESK_INTEGRATION_PANEL_WEBVIEW_PROBE=timings`，分别记录侧栏和详情的环境、控制器、消息桥及脚本初始化耗时。消息桥注册耗时同时覆盖同步注册和延后等待的路径。

父窗口子类回调在调整大小、焦点或位置时持有独立的 COM 引用，覆盖调用期间重入窗口销毁的情形。只有成功卸载回调的一方才释放注册时的引用。注册失败时立即回收该引用。[微软 COM 引用计数规则](https://learn.microsoft.com/windows/win32/com/rules-for-managing-reference-counts)

明确指定命名配置文件时，缺少 WebView2 配置文件控制器接口会返回创建失败。宿主随后选择对应的独立浏览器目录，保持浏览器存储边界。[WebView2 控制器配置](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/multi-profile-support)

升级 Wry 时复核 IPC 脚本注册时序、窗口标签映射和父窗口回调的释放顺序，并运行 `scripts/verify-panel.mjs` 覆盖首次加载、权限和面板生命周期。
