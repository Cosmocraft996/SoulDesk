# SoulDesk 的 Tauri 运行时补丁

源码来自 crates.io 的 `tauri-runtime-wry` 2.12.3 发布归档，SHA-256 为 `e1aa9d8b7a120f879f44fdc1053f7b7dbf416bf0bbc6a72b714dec46b782b52f`。许可见本目录的 Apache-2.0 和 MIT 文件。

回移植 Tauri 上游提交 [84af754a](https://github.com/tauri-apps/tauri/commit/84af754a644920c333c365184d9aa31d688fd055) 中窗口事件循环对象的所有权修复。只有界面线程上的运行时持有强引用。后台复制窗口或应用句柄时只复制原子的弱引用，界面线程负责提升引用和读取原生显示句柄。这样保留了既有异步建窗入口和窗口生命周期。

Windows 设置窗口、官方行情桌面和详情使用侧栏的浏览器数据根目录。运行时分别向 Wry 传入 `SoulDeskSettings` 与 `SoulDeskMarket` 配置名，侧栏使用原有默认配置。命名配置建窗失败时宿主选择相应的独立目录。`scripts/verify-panel-residency.mjs` 与 `scripts/verify-market-recovery.mjs` 核对浏览器进程号、配置路径、实际网页存储隔离和面板回收。[WebView2 多配置文件](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/multi-profile-support)

Windows 行情详情使用按窗口标签登记的一次性回调。Tao 创建原生窗口后、运行时创建 WebView2 控制器前，回调在窗口线程取得目标窗口句柄。登记随本次建窗调用结束而清除。宿主据此在最终详情窗口的客户区显示缓存蜡烛图。

升级运行时时核对上游版本已包含该提交，并重新检查通知打开 K 线、面板建窗与退出。
