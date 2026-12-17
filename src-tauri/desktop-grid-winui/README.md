# WinUI 桌面格子

格子界面源自 DeskBox 提交 `4cae1d4ebb0e416af7d66a764f52f6ccaafdda3a`。`deskbox.patch` 保存 SoulDesk 对该提交的修改。原版许可为 GPL-3.0。分发独立格子程序时，需附带许可与对应的完整源码，其中包括上游源码和本补丁。[固定版本源码](https://github.com/Tianyu199509/DeskBox/tree/4cae1d4ebb0e416af7d66a764f52f6ccaafdda3a)

`scripts/build-desktop-grid-winui.ps1` 使用固定散列的上游 ZIP、本地 .NET 10 SDK 和 NuGet 包目录复现构建。脚本只生成工作区内的源码副本和运行目录。使用 `-PrepareOnly` 可单独校验并应用补丁。

设置目录由 `scripts/export-deskbox-settings.py <DeskBox 的 src/DeskBox 目录> <输出 JSON>` 从固定版本提取。构建时由 `scripts/desktop-grid-catalog.ts` 筛出宿主已接入的设置。完整的上游对照界面仅供独立验收使用。

正式运行时，格子菜单通过 `--desktop-grid-settings` 返回 SoulDesk 主设置。管理、添加桌面项目、标签分组、归类预览和叠放规则都在这里完成。格子进程负责校验并保存布局。文件列表按需获取，提交前重新核对路径、归属和规则。映射目录、选择图片和导入导出仍使用系统选择器。

格子和搜索窗口使用格子自己的主题。语言、启动和更新沿用宿主，不提供格子云同步。普通标签保存文件引用，映射标签显示目录内容，搜索标签通过可选字段 `Search` 标识，旧布局默认关闭。搜索格子最多一个，可在「格子管理」或「搜索与维护」添加，不接收文件和整理规则。

WinUI 从引擎读取名称、位置、折叠状态和成员。鼠标拖放、标签切换、拆组、手动折叠和完成定位都会提交请求，由引擎核对会话及布局版本后更新 `layout.json`。格子使用物理屏幕坐标和逻辑尺寸，位置保存使用对应的显示器组合。系统拖放回调完成后再等待引擎保存引用，确保拖放源能及时退出 Windows 的拖放循环。

「跟随默认」「悬停自动展开」「单击展开」「始终展开」按格子保存。旧布局沿用已有的悬停设置。标签切换、位置确认和展开方式变更复用同一格子窗口。位置保存保留折叠胶囊与展开面板的相对位置。未分组图标根据文件引用增减，位置或折叠配置变更时复用已有的图标控件。

「胶囊与布局」设置默认展开方式。「格子管理」可恢复隐藏格子，调整单格外观、视图和排序，分别锁定位置和大小。布局 JSON 增量记录这些选项，旧版的合并锁和排序方向沿用原语义。对齐线使用 DeskBox 的窗口边缘计算，候选窗口来自当前格子会话。

在格子标题栏的「更多」、文件区空白处右键菜单或「格子管理」中，可删除格子。多标签格子可只移除当前标签、删除整个格子，或用「解散分组」把所有标签拆成独立格子。解散后活动标签留在原位。删除只移除布局和引用，原文件、快捷方式和映射目录均保留。误操作后可在「格子管理」中撤销上次布局。标题栏的关闭按钮只隐藏格子。

自定义堆栈的成员、名称、顺序和分组设置写入布局。标题图标和背景图使用 DeskBox 原有选择器与渲染控件，图片副本保存在格子数据目录的 `artwork/widget-assets/`。显示器绑定、Ctrl 联动和胶囊栏依照原有位置计算接入当前会话。绑定的显示器离线时会先显示在可用屏，再按绑定恢复。

普通格子拖放、添加本机文件和「桌面整理」只保存原路径引用。整理可按类型或通配符预览。格内拖动按图标或列表的可见顺序插入，提交时切换为手动排序。`Shift+F10` 与右键菜单共用可用操作，`Ctrl+Shift+Home/End` 可将选择移至首尾。旧版 `organization-history.json` 仅用于核对和恢复历史操作，恢复前检查原路径及文件内容。新归类不会创建收纳目录或搬移记录。

从 Windows 拖入时优先读取[原始文件列表](https://learn.microsoft.com/windows/win32/shell/clipboard#cf_hdrop)中的完整路径，保留快捷方式本身。普通格子只接受链接或复制效果，拒绝只允许移动的拖放。文件列表、窗口边缘和堆叠弹层共用同一套引用校验。刚创建或改名的图标允许在目录通知到达前提交，由控制器复查真实桌面。多选中有失效或未授权的路径时整批拒绝。

拖入、粘贴和手动添加前会核对文件可见性。隐藏项目和 `desktop.ini` 无法在格子里显示，包含这些项目的选择不会保存。原有引用仍可从格子管理中移出。已归类的桌面文件变为隐藏时保留引用，格外列表按 Windows 自身的显示选项处理。单独隐藏格子仍保留自动整理规则。

「胶囊与布局」提供多屏预览、排布、固定和断屏策略。胶囊栏拖排使用上游的槽位计算，同屏顺序单独持久化。临时显隐使用已有窗口，默认不注册快捷键。暂停时恢复原生图标。

「搜索与维护」可更改搜索快捷键、来源、筛选和数量。搜索默认 `Ctrl+Alt+F`，`>` 查看格子指令，`=` 输入算式。最近搜索只在主动开启时保留于内存。定时快照默认关闭，本机设置和收藏不随布局导入。详见[本版对照与验证](../../docs/桌面格子-DeskBox补齐清单.md)。

格外图标由 Windows 处理。没有桌面项目入格时直接使用 Explorer。需要筛选时由格子引擎承载 Windows 桌面文件视图，按完整路径排除格内项目，保留系统文件菜单、选择、删除和排列功能。文件保持原路径和属性。移出最后一个桌面项目时交还原列表。

首次枚举期间连续入格时，取得文件视图后按最新名单刷新。若 750 毫秒后仍有已入格图标残留或格外项目缺失，在原视图上再筛选一次。核对名单时只读取 Shell 项目标识。排序、间距或图标坐标不可用时，沿用 Windows 视图的排列。只有名单核对通过、背景绘制正常且原列表让出后，才在格内显示对应项目。

同一批拖入已保存但两秒后仍未完成交接时，格子会提示正在更新桌面。文件视图核对限时 7 秒，原列表让出限时 5 秒。受阻时可在「设置 → 桌面格子」的运行状态中查看原因。筛选失败时保留原桌面和布局引用，自动按 2、4、8、16、30 秒的间隔重试，后续间隔保持 30 秒。重新拖入会立即复查。目录变化和定期核对时检查同路径重建的快捷方式，只在列表出现已入格项目时重新筛选。

守护进程核对 WinUI 首帧和筛选窗口后才切换列表。筛选失败时保留原桌面。正常结束筛选时，只同步用户修改的排列项。桌面图标显隐和文件属性互相独立。

## 界面状态与恢复

普通布局和备份格式不变，仍限 4 MiB。引擎与 WinUI 的会话协议升级到版本 2。`Boxes` 只传已获准显示的成员，`Files` 补充其余可用路径。正式会话不传格外桌面清单。拖入和粘贴的桌面候选仍由引擎逐项核对。新版界面可读版本 1，旧界面遇到版本 2 会在接管桌面前退出。格子状态、WinUI 操作请求及主设置回复分别限 16 MiB，主设置的请求限制保持不变。

窗口移动、缩放和等待操作期间暂停轮询。恢复后从第一次实际读取失败开始计算 3.5 秒宽限。已完成的布局操作遇到回执占用时只补发结果，持续无法发布界面状态时先交还桌面，再使用保存的布局重新连接。主设置的过期回复不会重新执行原命令。

界面刷新期间继续从界面线程发送心跳，并标记 `Refreshing`，此时不能确认首帧。无响应保护仍为 4.2 秒，已启动界面的单次窗口更新另限 55 秒。普通格子每次刷新最多同时探测 8 个文件，先确定显示顺序，再更新控件和加载图标。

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

运行 `./scripts/verify-desktop-grid.ps1 -NativeFolder` 检查主设置请求、样本布局、连续拖入、筛选交接、系统菜单、自动排列、备份和文件引用。文件视图只绑定新建的隔离目录，仅查询系统删除命令。加上 `-Renderer <解包目录>/desktop-grid-winui/SoulDeskGridWinUI.exe` 可在隐藏桌面检查同名文档与快捷方式的 Windows 拖放数据包、WinUI 窗口复用、搜索格子、菜单，以及图标和列表的插入位置与保存顺序。检查使用已布局的控件、文件数据包和测试请求，物理输入与真实 Explorer 交接需另验。

在隔离 Windows 11 的真实 Explorer 上安装验收包。记录实际版本、程序散列、缩放和显示器，检查启用、暂停、退出恢复以及普通文件和快捷方式的原路径、属性、内容和桌面坐标。分别验证未筛选和筛选时的文件菜单、键盘、图标双击及桌面空白双击。显示器拔插、混合缩放和 Explorer 重启单独记录。历史测试范围见[桌面格子补齐清单](../../docs/桌面格子-DeskBox补齐清单.md)。
