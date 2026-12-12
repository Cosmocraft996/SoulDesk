# WinUI 桌面格子

格子界面源自 DeskBox 提交 `4cae1d4ebb0e416af7d66a764f52f6ccaafdda3a`。`deskbox.patch` 保存 SoulDesk 对该提交的修改。原版许可为 GPL-3.0。分发独立格子程序时，需附带许可与对应的完整源码，其中包括上游源码和本补丁。[固定版本源码](https://github.com/Tianyu199509/DeskBox/tree/4cae1d4ebb0e416af7d66a764f52f6ccaafdda3a)

`scripts/build-desktop-grid-winui.ps1` 使用固定散列的上游 ZIP、本地 .NET 10 SDK 和 NuGet 包目录复现构建。脚本只生成工作区内的源码副本和运行目录。使用 `-PrepareOnly` 可单独校验并应用补丁。

设置目录由 `scripts/export-deskbox-settings.py <DeskBox 的 src/DeskBox 目录> <输出 JSON>` 从固定版本的设置窗口和分区模板提取。运行时仅加载目录中的界面描述。可用操作通过设置专用会话保存本地布局，其他控件显示禁用提示。

WinUI 从引擎读取名称、位置、折叠状态和成员。鼠标拖放、标签切换、拆组、手动折叠和完成定位都会提交请求，由引擎核对会话及布局版本后更新 `layout.json`。格子使用物理屏幕坐标和逻辑尺寸，位置保存使用对应的显示器组合。系统拖放回调完成后再等待引擎保存引用，确保拖放源能及时退出 Windows 的拖放循环。

「跟随默认」「悬停自动展开」「单击展开」「始终展开」按格子保存。旧布局沿用已有的悬停设置。标签切换、位置确认和展开方式变更复用同一格子窗口。位置保存保留折叠胶囊与展开面板的相对位置。未分组图标根据文件引用增减，位置或折叠配置变更时复用已有的图标控件。

管理窗口设置默认展开方式。格子菜单提交显示与隐藏、改名、独立锁定位置和大小、视图、排序、自动堆叠、目录打开方式、胶囊方向与宽度，以及标签的显示方式。已隐藏的格子可从管理列表恢复。布局 JSON 增量记录这些选项，旧版的合并锁和排序方向沿用原语义。对齐线使用 DeskBox 的窗口边缘计算，候选窗口来自当前格子会话。

自定义堆栈的成员、名称、顺序和分组设置写入布局。标题图标和背景图使用 DeskBox 原有选择器与渲染控件，图片副本保存在格子数据目录的 `artwork/widget-assets/`。显示器绑定、Ctrl 联动和胶囊栏依照原有位置计算接入当前会话。绑定的显示器离线时会先显示在可用屏，再按绑定恢复。

「桌面整理 → 预览搬移」会在确认后移动勾选的同盘项目。普通格子的目标文件夹位于 `organized/`，映射格子使用映射目录。整理历史位于 `organization-history.json`。每项操作先写入记录，再搬移原文件。恢复前核对原路径及文件内容。布局备份保存配置和引用，图片与搬移历史按本地数据目录管理。

引擎等待 WinUI 首帧及窗口归属校验通过，再交由独立守护进程接管 Explorer 图标。

## 完整签名安装包

在宿主根目录使用 PowerShell 7、.NET SDK 10.0.402、7-Zip 和宿主签名环境运行 `pnpm build`。首次构建下载下面指定的归档，按锁文件还原 NuGet 包。缓存位于 `artifacts/grid-inputs/`。发行工作流先独立执行 `./scripts/build-desktop-grid-winui.ps1 -Release`，再将生成的 `artifacts/souldesk-grid-release.json` 传给 Tauri。正式标识、通知图标、警报声音与更新签名沿用宿主配置。安装包校验会解包比对全部运行文件和对应源码。

已备齐离线输入时，使用 `./scripts/build-desktop-grid-winui.ps1 -Release -BuildInstaller -UpstreamArchive $gridArchive -Dotnet $gridDotnet -PackageCache $gridPackages`。从干净检出复现补丁时，使用本目录的 `source/deskbox-upstream.zip` 或下方固定归档和同版宿主仓库的脚本。安装包内的 `source/deskbox.patch` 与宿主仓库的补丁应逐字节一致。源程序在解压的 DeskBox 根目录中执行 `git apply ../deskbox.patch` 即可还原修改。

## 从干净检出构建独立验收安装包

1. 在仓库根目录完成[宿主依赖准备](../../docs/22-换机与维护指南.md#新电脑准备)。安装上游 `global.json` 要求的 .NET SDK 10.0.402 或同功能带较新的补丁版。
2. 下载[固定提交的 ZIP](https://codeload.github.com/Tianyu199509/DeskBox/zip/4cae1d4ebb0e416af7d66a764f52f6ccaafdda3a)。脚本要求 SHA-256 为 `479A208A9D4818206BC393082A29467D7E6674F8C40083462C6733D1303653FF`。
3. 把下面的归档路径和 NuGet 缓存路径替换为本机可写路径。已有锁定依赖缓存时，从生成 WinUI 运行文件开始。

```powershell
$gridArchive = 'C:/souldesk-inputs/deskbox-upstream.zip'
$gridPackages = 'C:/souldesk-inputs/grid-nuget'
$gridDotnet = (Get-Command dotnet.exe -ErrorAction Stop).Source
$gridScript = './scripts/build-desktop-grid-winui.ps1'

# 在缓存为空的新电脑上，先按上游锁文件联网填充同一缓存。
$gridPrepared = & $gridScript -UpstreamArchive $gridArchive -PrepareOnly
$gridSource = ($gridPrepared | Where-Object { $_ -like '源码目录 *' } | Select-Object -Last 1).Substring(5)
Push-Location -LiteralPath $gridSource
try {
    & $gridDotnet restore src/DeskBox/DeskBox.csproj --locked-mode --packages $gridPackages `
        -p:Platform=x64 -p:RuntimeIdentifier=win-x64 -p:DeskBoxShellThumbnailProxy=false `
        -p:DeskBoxRustNative=false -p:PublishAot=false -p:WindowsAppSDKSelfContained=true `
        -p:SelfContained=true -p:SoulDeskGridPreview=true
    if ($LASTEXITCODE -ne 0) { throw '无法还原锁定的 WinUI 依赖。' }
} finally {
    Pop-Location
}

# 生成 WinUI 运行文件及独立安装配置。
& $gridScript -UpstreamArchive $gridArchive -Dotnet $gridDotnet -PackageCache $gridPackages
```

把最后输出的「运行目录」作为下一条命令的路径：

```powershell
$gridRuntime = 'C:/path/to/SoulDesk/artifacts/grid-winui-build-xxx/bin'
$gridConfig = & $gridScript -UpstreamArchive $gridArchive -TestBundleRuntime $gridRuntime
node scripts/desktop.mjs build --config $gridConfig -- --locked
```

验收包名为 SoulDesk Grid QA，使用独立应用标识 `local.souldesk.grid.qa`，不登记正式通知协议，也不接收正式更新。同一运行目录用 `-BundleRuntime` 生成本地完整包配置。单独使用这两种配置均不生成更新签名。正式构建须使用 `-Release`。

## 运行与验收

运行 `./scripts/verify-desktop-grid.ps1` 检查样本布局、材质、透明度、备份和文件引用。加上 `-Renderer <解包目录>/desktop-grid-winui/SoulDeskGridWinUI.exe` 可在隐藏桌面运行 WinUI 窗口检查。这些结果不能代替真实桌面的材质观感、物理输入或图标恢复验收。

在隔离 Windows 11 的真实 Explorer 上安装验收包。记录实际版本、程序散列、缩放和显示器，检查启用、暂停、退出恢复以及普通文件和快捷方式的原路径、属性、内容和桌面坐标。物理鼠标的空白双击、原生与投影图标双击分别验证。显示器拔插、混合缩放和 Explorer 重启单独记录。历史测试范围见[桌面格子补齐清单](../../docs/桌面格子-DeskBox补齐清单.md)。
