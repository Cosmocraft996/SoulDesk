# 桌面格子与 DeskBox 对照及验收

## 按改动选择回归项

先按[现行格子行为](02-技术方案与Codex实施指南.md#独立桌面格子)选取受影响的行。下方按日期保留历史结果，旧版的文件搬移、自绘格外图标和独立托盘仅供追溯。修复时先记下出错版本、触发步骤和可观察的失败结果，再用同样的步骤复测修复版。偶发问题记录复现次数和总次数。

| 改动范围 | 复测步骤 | 通过条件 |
| --- | --- | --- |
| 桌面接管与双击 | 从设置启用，经主托盘暂停、再启用并退出。分别在无项目入格、已入格、交还桌面后，单击和双击未分组的快捷方式，再双击空白处。 | 图标在预期位置可选中，双击实际打开样本且不切换侧栏。启用空白双击开关时，仅空白双击切换侧栏。暂停和退出后原生图标仍可操作。 |
| 文件拖入与移出 | 首次加载时连续拖入同名文档和快捷方式，跨格移动、多选拖回桌面、取消拖动，再移出最后一项。 | 分别确认引用已保存、系统列表已排除、格内已显示。交接受阻时原桌面仍可用并有提示，恢复后只显示一份。拖回桌面只解除普通格子引用，不生成副本。取消不改归属，原路径、属性与内容校验值不变。 |
| 展开、折叠与分组 | 分别在始终展开、手动折叠和悬停模式下拖动，切换标签、合组拆分并重启。 | 拖动不重置展开方式，位置和活动标签按操作保存，格外图标不闪烁。原生文件菜单、选择和排列仍可用。 |
| 多屏与壁纸 | 用主屏 100%、副屏 150% 复测跨屏拖动、副屏位于左侧或上方、断开、换屏和重接。另测壁纸列表残留已断开的屏幕。 | 同一主屏共用格子位置和尺寸，主动放在副屏的格子按对应组合恢复。格外自动排列从主屏开始，手动位置按实际布局核对。各屏背景正常，未分组图标在预期坐标可双击。 |
| 退出、卡死与唤醒 | 分别测试正常退出、强制结束、界面卡死、Explorer 重启和休眠唤醒。对照已启用、主动暂停、临时隐藏三种状态。 | 失效时交还原生图标并确认可双击。已启用的格子在唤醒或 Explorer 重启后恢复，主动暂停不重开，临时隐藏不被取消。模拟唤醒与实际休眠分开记录。 |
| 状态读写与自动整理 | 连续添加文件。模拟拖动暂停轮询 3.7 秒，恢复读取时短暂占用状态文件。另测保存成功但回执受阻、自动整理重试前手动改归属。 | 短暂占用不导致退出，解锁后显示最新布局。只补发回执，不重复添加或生成多条撤销记录。重试前复核归属，单独隐藏的格子仍按规则收纳。 |

### 验收环境与记录

1. 从仓库根目录运行 `./scripts/verify-desktop-grid.ps1 -NativeFolder` 检查模型和隔离文件视图。涉及 WinUI 时按[运行与验收](../src-tauri/desktop-grid-winui/README.md#运行与验收)加 `-Renderer` 检查隐藏桌面。两种检查均不覆盖真实 Explorer 的接管和物理输入。
2. 发布前真实环境验收可选。涉及桌面接管、输入、拖放、多屏或故障恢复时，按[项目交付规则](../AGENTS.md#5-验证与交付)提示用户选择。跳过的场景标记未验，保留隔离检查结果。
3. 选择实测后，在隔离 Windows 的真实 Explorer 中安装本次完整候选包，从实际设置和托盘入口复测。启用前记录样本文件与快捷方式的路径、属性、内容校验值和图标坐标，退出后再次核对。故障注入仅在通过[访客身份检查](../scripts/desktop-grid-test.cs)的测试机执行。
4. 实测时记录版本、安装后宿主和格子渲染器的 SHA-256、显示器与缩放、输入方式、复测结果和未验项。换包后注明差异，未经复测的场景不能沿用旧包的通过结论。隔离测试由 Codex 完成，交给用户手测时使用正式安装版。

## 2026-12-18 · SoulDesk 0.5.39 · 更换副屏时保留主屏布局

- 同一块主屏共用格子的位置和尺寸。在公司和家里切换不同的外接副屏，或只用笔记本内屏时，无需重新排布。主动移到副屏的格子仍按对应组合恢复。已绑定显示器的格子继续服从绑定及断屏设置。
- 旧版按整套显示器保存布局，可能将一套布局的局部位置与另一套的剩余位置拼在一起。升级后优先选同一主屏记录最完整的一套，再补缺少的格子。主屏的拖动、缩放、联动移动和自动排布共用这套位置。仅连接或拔掉副屏不会修改保存的数据。

### 隔离验证

`scripts/verify-desktop-grid.ps1 -NativeFolder -Renderer <格子程序路径>` 通过。模型用 6 个格子、两套完整度不同的旧记录、左右两种副屏与不同缩放，核对重叠、重开、单屏恢复、主动移屏、自动排布与删除。另通过原生文件视图和隐藏桌面的 WinUI 检查。未在日常电脑上实际插拔两台外接显示器。

## 2026-12-17 · SoulDesk 0.5.38 · 休眠唤醒恢复

- 修复唤醒后开关仍启用、格子却未恢复的问题。原先守护进程交还桌面时，若 Explorer 窗口没有变化，已接管过的格子就会停止重连。
- 守护按 [Windows 工作时间](https://learn.microsoft.com/en-us/windows/win32/api/realtimeapiset/nf-realtimeapiset-queryunbiasedinterrupttime)检查控制器和界面心跳。平时连续 4.2 秒无响应会触发保护。检测到睡眠后，唤醒的前 10 秒给系统和界面恢复，持续卡死仍会交还图标。
- 控制器合并电源通知，并用系统时钟差值补查遗漏的唤醒。复查启用开关后，在 90 秒内允许原桌面断开重连，成功后停止重试。健康会话不重建。主动暂停、恢复 Windows 图标、临时隐藏和隔离运行的选择保持不变。

### 隔离验证

`scripts/verify-desktop-grid.ps1 -NativeFolder -Renderer <格子程序路径>` 通过。模型模拟一小时休眠、唤醒宽限与持续卡死。在隐藏的 Windows 桌面向测试控制器发送唤醒消息，检查守护先退出、同一桌面限时重连、重复消息、临时隐藏和主动暂停。未让日常双屏电脑实际休眠，下一次真实唤醒仍需观察。

## 2026-12-17 · SoulDesk 0.5.37 · 状态读写与自动整理

- 拖动和缩放期间暂停轮询。短暂读取失败时保留已有画面，刷新窗口期间继续发送心跳。状态文件或主设置回复被占用时补发最新结果，避免重复添加和重复撤销记录。会话兼容性见[界面状态与恢复](../src-tauri/desktop-grid-winui/README.md#界面状态与恢复)。
- 普通格子在添加前拒绝无法显示的隐藏项目和 `desktop.ini`。刚创建的桌面文件可以直接粘贴，提交前复核实际路径。拖放不再临时修改文件和父目录的隐藏、系统属性，拖放日志不写入路径样本。
- 自动整理在保存受阻时按 2、4、8、16、30 秒的间隔重试，之后每 30 秒重试。每次重新检查文件稳定性、归属和规则。手动归类、删除文件或关闭自动整理会取消等待。单独隐藏的格子继续按规则收纳。

### 隔离验证

- 格子引擎和 WinUI 编译通过。`scripts/verify-desktop-grid.ps1 -NativeFolder -Renderer <格子程序路径>` 通过模型、系统文件视图及隐藏桌面检查。备用界面的 `--surface` 通过拖放、折叠、标签、映射、搜索和导入检查。抽查本轮 WinUI 日志未发现绝对路径，退出后的会话快照已清空文件和格子列表。
- 使用 3600 条模拟长中文路径验证大布局、批量拖排和主设置移出列表。占用状态文件期间，控制器定时任务保存一次布局，解锁后界面版本只增加一次，一次撤销可恢复。另测隐藏文件混选、主设置回复被占用、自动整理重试前切换规则及隐藏目标收纳。
- 直接调用本轮 WinUI 程序集，暂停轮询 3.7 秒后短暂占用状态文件，解锁后下一轮读取成功。模拟刷新期间连续写入 7 次心跳，覆盖 4.2 秒守护阈值。持续占用仍会超时。该测试没有在真实 Explorer 上触发守护进程恢复，也没有在日常双屏桌面上执行物理拖放、接管或安装升级。

## 2026-12-16 · SoulDesk 0.5.36 · 拖回桌面与连续添加

从普通格子把单个或多个项目拖回桌面，松手后按原路径整批移出格子。桌面项目恢复显示，其他目录的文件仍在原处。取消拖放、跨格移动和拖到其他应用不触发桌面移出。映射目录与搜索结果沿用原有行为。旧版已生成的副本不会自动清理。

- 拖动期间在桌面层临时接收放下事件，核对原始文件列表后提交一次移出请求。没有收到桌面放下事件时，不能仅凭系统返回的链接或复制结果移除引用。
- 同时添加和筛选时，界面可能恰好读到正在替换的状态文件。遇到文件短暂缺失或共享冲突时仅重新打开读取句柄，不重复提交请求。轮询短暂失败时保留已有窗口和心跳，仍检查会话身份和版本。
- 隔离测试覆盖同名文档与快捷方式的多选、拖离取消、拒绝仅复制、移出后再添加，以及文件指纹、双屏排列、格内顺序、菜单与窗口复用。使用 Windows 文件数据包和隐藏测试窗口，未在日常桌面模拟物理拖动。
- 使用新旧 WinUI 程序的读取逻辑对照，旧版轮询临时缺失的文件时抛出异常，新版在恢复后读到新版本。并发替换 1,000 次、读取 2,029 次后读到最终版本。
- 隐藏桌面独占测试状态文件 1.5 秒后，原窗口仍能显隐和接收更新。保留数据从 0.5.35 更新到 0.5.36，双屏下 5 个格子、52 条引用均已加载，布局校验值未变。

## 2026-12-15 · SoulDesk 0.5.34 本地候选 · 双屏格外图标排列

副屏在主屏左侧或上方时，整个桌面的左上角可能位于副屏。格外的 Windows 列表现在按主屏优先设置[各屏工作区](https://learn.microsoft.com/windows/win32/controls/lvm-setworkareas)，坐标相对于列表原点，排除任务栏。仅设置本进程创建的列表，沿用 Windows 的自动排列或手动位置。

- 隔离文件夹模拟副屏偏左、偏上，核对自动排列、换一批筛选项和手动跨屏摆放。
- 使用本机双屏和原桌面名单做离屏对照。两轮分别显示 46 和 45 个项目，名单均符合预期，全部位于主屏。原桌面 83 个图标的位置及排列设置未变。
- 本机保留数据从 0.5.33 更新后，格外列表的 46 个图标均从左侧副屏回到主屏。更新前后原桌面图标标识及位置、格子布局的校验值分别一致。未在真实桌面手动拖动图标或热插拔显示器。

## 2026-12-15 · SoulDesk 0.5.33 本地候选 · 多屏壁纸与拖入交接

图标拖入后若提示“无法读取 Windows 桌面背景”，先检查壁纸记录与在用屏幕是否一致。Windows 的[壁纸显示器列表](https://learn.microsoft.com/windows/win32/api/shobjidl_core/nf-shobjidl_core-idesktopwallpaper-getmonitordevicepathcount)可能包含已断开的屏幕。[读取显示器范围](https://learn.microsoft.com/windows/win32/api/shobjidl_core/nf-shobjidl_core-idesktopwallpaper-getmonitorrect)时只采用返回成功（`S_OK`）且与在用屏幕坐标匹配的记录。缺少任一在用屏幕或无法绘制壁纸时仍保留原桌面。

Windows 文件列表刷新时可能先返回图标名单，稍后才恢复背景绘制。首次试绘无响应时，在原有 7 秒期限内继续核对。确认名单、背景和原列表交接后，格子才显示已保存的项目。

- 本机双屏有三条壁纸记录。0.5.32 读取第三条时返回 `0x80004005`，候选版成功绘制 4480 × 1600 背景。隔离检查覆盖无效记录排在前面、重复记录和缺少在用屏幕。
- 隔离文件夹验证了连续拖入、刷新、同名文档与快捷方式、格外图标和分区背景颜色，原文件内容和属性保持不变。
- 本机保留数据从 0.5.32 升级后，原布局的两条快捷方式自动出现在格子渲染清单中，窗口确认了该版本，等待和错误状态清除。筛选列表可见，原列表已让出。两条快捷方式的内容指纹、大小和属性均未改变。未用鼠标重新拖放。

## 2026-12-15 · SoulDesk 0.5.32 格子保存后等待桌面更新

把图标名单与可选的排列信息分开核对。Windows 无法读取排序列、坐标或应用排列时，仍按完整标识确认格内项目已排除、原有格外项目未丢失。读取不到完整名单或背景绘制失败时保留原桌面。交接失败后显示原因，主动再次拖入时立即复查。

- 在独立布局中使用本机真实 Explorer、控制器、守护进程和 WinUI 窗口，从松手后提交引用的步骤开始。0.5.31 基线和候选版均确认了快捷方式入格，窗口辅助功能接口能读到对应项目。移出后 40 个图标位置、快捷方式内容和属性均未改变。测试未模拟物理鼠标拖动。
- 在隔离文件视图中分别模拟排序列、坐标读取和排列写入失败。0.5.31 在名单已正确时仍会超时，候选版三种情况均完成核对。另行验证了 Windows 错误到 .NET 异常的转换。
- 截图来自另一台电脑，尚未取得该机的交接错误。这些测试不能确认该机的具体故障原因。

## 2026-12-15 · SoulDesk 0.5.31 拖入与桌面筛选联动

“添加到格子”表示当前格子支持拖放。松手后，控制器先核对并保存引用，再等待 Windows 将对应图标从格外列表排除。只有这两步都完成，文件才在格子内显示。

- 同一布局下，目录通知和筛选确认不再打断拖入、跨格或移出。等待期间仍允许再次拖入，格内暂缓显示的成员保留在原布局中。实际布局变更或暂停后，旧请求仍会被拒绝。
- Windows 返回旧名单时，在同一视图中补做一次筛选。两秒后仍未交接时，格子提示已保存且正在等待。布局文件短暂被占用时，带备份的原子替换最多重试五次。持续失败时不确认操作，也不修改内存布局。
- 桌面快捷方式按自身完整路径登记。处理普通格子、窗口边缘和堆叠弹层接到的外部文件时，不向拖放源请求移动。格内拖排和堆叠成员调整沿用各自入口。

回归检查使用隔离目录、Windows 文件视图、隐藏测试桌面和 WinUI 数据包。只读对照另外使用本机桌面清单，三轮筛选均未误排除或漏出项目，原列表的可见状态及 40 个图标的位置保持不变。未在日常 Explorer 中接管列表、用鼠标实际拖放或删除文件。

## 2026-12-15 · SoulDesk 0.5.30

修复首次加载期间连续拖入时，文件或快捷方式同时出现在格子和桌面的问题。旧版可能在 Windows 开始枚举后错过新的排除名单，超时后本次会话不再筛选。

- 取得 Windows 文件视图后按最新名单刷新。确认原列表已让出、格外视图已排除对应图标后，才在格子里显示该项目。文件路径、内容和隐藏属性保持不变。
- 筛选暂时失败时，保留桌面图标和格子引用，自动重试。软件在原路径重建快捷方式后，若系统列表又显示了该图标，重新筛选时仍保留其他已入格项目。
- 格外的选择、右键菜单、删除和排列由 Windows 处理。移出最后一个桌面项目后恢复原列表。

隔离测试复现了旧版连续入格超时，修复后通过同名文档与快捷方式、同路径替换、刷新、菜单和自动排列检查。只读隐藏视图对照中，三轮筛选均未重复显示或误排除，原桌面 40 个项目的位置和列表可见性未变。未在日常桌面执行真实删除或接管操作。

## 2026-12-14 · SoulDesk 0.5.29

在格子标题栏的「更多」、文件区空白处的右键菜单或「设置 → 桌面格子 → 格子管理」中操作。右上角的关闭按钮只隐藏格子。

- 「删除格子」移除布局和引用，保留原文件、快捷方式及映射目录。多标签格子可选择「移除当前标签」或「删除整个格子」。
- 「解散分组」将所有标签拆成独立格子，保留各自的内容和设置。活动标签留在原格子的位置，归类规则的优先级保持不变。
- 删除和解散都需要确认。确认时若标签成员或顺序已变，请重新操作。误操作后可在「格子管理」中选择「撤销上次布局」。

隔离验证覆盖主设置的取消与过期确认、删除最后一组、原文件指纹、解散和撤销。隐藏桌面的 WinUI 测试核对了分组菜单及拆出、删除、恢复时的窗口状态，未接管日常桌面。

## 2026-12-14 · SoulDesk 0.5.27

审查覆盖格子管理、文件与堆栈、外观、胶囊与布局、桌面整理、搜索与维护，以及宿主启动和交还 Windows 桌面的过程。沿用原路径引用和独立主题。语言、启动、更新继续由宿主管理，功能格子只保留搜索。

| 场景 | 已核对的行为与调整 |
| --- | --- |
| 启用与退出 | 只记住明确的启用或暂停。正常退出和临时隐藏保留选择，主动恢复 Windows 图标会记为暂停。旧版没有开关记录时默认关闭。保留应用数据的重装沿用本机选择。 |
| 壁纸和格外图标 | 已在隔离的 Windows 文件列表复现白底。现在由列表的直接父窗口绘制本机壁纸，试绘成功后才切换。视图失效时撤下覆盖层。格外菜单、拖放数据和排列继续由 Windows 提供。 |
| 归类与拖排 | 普通格子只变更路径引用。开启自动整理时以当前桌面为起点，暂停期间的文件留给手动预览。等候新文件写完时只检查候选项目，已手动归类的项目退出等待。 |
| 设置与搜索 | 保存中切换分类会在保存后加载新页，旧页回复不能重新打开选择器。搜索在扫描目录时检查取消请求，补充来源没有新结果时不重复推送首批列表。 |
| 备份与恢复 | 首次保存空快照时先写主布局。手动快照、自动备份和定时快照都用时间和内容摘要核对确认。主布局丢失但仍有备份时先确认恢复，旧的自动整理、公共桌面和索引搜索授权不会直接生效。 |
| 会话和保存 | 正常关闭时用精简的关闭通知替换当次文件清单，正式模式释放本次首帧报告。保留历史会话目录。对 [Windows 原子替换](https://learn.microsoft.com/windows/win32/api/winbase/nf-winbase-replacefilew) 中原件和待写文件均保持原名的短暂占用，最多重试三次。持续失败会报错。 |

### 本地验收范围

- `./scripts/verify-desktop-grid.ps1 -NativeFolder` 使用临时文档和快捷方式，核对六种壁纸模式、分屏裁剪、空列表、刷新、右键菜单、位置、文件引用、快照替换和文件占用。没有执行真实文件删除。
- 同一脚本附加 `-Renderer` 和本地 WinUI 可执行文件，在隐藏桌面核对图标与列表拖排、菜单、F5 窗口复用、显隐、位置、胶囊顺序及退出。另用隔离控制器连续启动三次，检查首次快照、保存选择、主动恢复和宿主退出。隔离模式不会自动接管真实桌面。
- 格子验收程序的 `--surface` 在另一张隐藏桌面核对列表交还、快捷方式拖入、折叠、标签、目录映射、搜索窗口复用、主题切换和导入。两个 WinUI 测试会话正常退出后，状态文件的文件清单和格子列表均为空。
- 已核对设置目录与全部 61 个后端设置行的对应关系。0.5.27 发行候选的前端 115 项测试、生产构建和静态检查通过。宿主库测试通过 797 项，默认跳过 5 项需要外部网络或额外样本的检查。格子引擎的验证使用临时目录，没有替换日常安装或写入用户布局。
- 尚需实机复核保留数据重装、真实 Explorer 重启及回收站、软件升级替换快捷方式、混合缩放多屏热插拔和第三方动态壁纸。Windows 壁纸设置只能反映系统提供的背景。

## 2026-12-14 · SoulDesk 0.5.26

0.5.25 会用自己的控件重绘未分组图标，导致 Windows 的删除、自动排列和右键菜单无法正常使用。0.5.26 移除这套控件。桌面格子仍使用原路径引用，文件内容和隐藏属性不随分组改变。

| 场景 | 当前行为 |
| --- | --- |
| 没有桌面项目入格 | 保留原来的 Explorer 桌面。只有搜索、映射目录或桌面外文件时同样如此。 |
| 部分桌面项目已入格 | 使用 Windows 桌面文件视图，仅排除已引用的完整路径。格外右键、快捷键、选择、排列、拖放由 Windows 处理。系统版本和已安装的菜单扩展会影响实际菜单。 |
| 删除或移出 | 格外的「删除」操作真实文件，适用 Windows 自身的权限、确认和回收站规则。普通格内的「移出格子」只解除引用。 |
| 暂停、退出或移出最后一项 | 恢复 Explorer 原列表。正常结束且显示器未变化时同步用户调整的排列。筛选失败时保留原桌面并提示，格内引用可能同时显示在桌面。 |

### 本版验证

- 用 `./scripts/verify-desktop-grid.ps1 -NativeFolder` 检查真实的 Windows 文件视图。样本包括一份文档、指向它的同名快捷方式和另一份未分组文档。核对系统菜单的删除、复制、属性命令，自动和手动排列，原路径拖放数据，刷新和解除筛选。未执行文件删除。
- 在不显示的独立视图中比对原桌面，按系统间距排布，核对筛选后的项目和位置。只读检查中，系统背景菜单提供查看、排序、刷新、自动排列和网格对齐，原桌面检查前后保持一致。
- 隐藏 Win32 桌面使用测试窗口验证切换条件、列表标记、失效与退出，同时复测格子拖排、菜单、F5 复用、搜索和目录映射。
- 真实安装后的物理键鼠操作、回收站行为、第三方菜单扩展和混合缩放多屏仍需在隔离访客中复核。下列旧版记录中的格外图标重绘和原生列表接管方式已被本版取代。

## 2026-12-14 · SoulDesk 0.5.25

此次重新核对[固定版源代码](https://github.com/Tianyu199509/DeskBox/tree/4cae1d4ebb0e416af7d66a764f52f6ccaafdda3a)、[DeskBox 1.6.2 发行说明](https://github.com/Tianyu199509/DeskBox/releases/tag/v1.6.2)与[上游变更记录](https://github.com/Tianyu199509/DeskBox/blob/v1.6.2/CHANGELOG.md)。WinUI 仍从原先锁定的 1.5.9 源码和仓库补丁构建。新版对照用于选择交互和优化方向，具体实现以 SoulDesk 的原路径引用、单一管理入口和本机授权为准。

### 使用与兼容性

从「设置 → 桌面格子」进入。格子标题菜单可直接定位当前格子和标签。只查看设置不会接管 Explorer 图标。

| 设置页 | 已有能力与本版补齐内容 |
| --- | --- |
| 格子管理 | 新建普通格子、映射目录或添加一个搜索格子。改名、合并拆分标签、隐藏与恢复、锁定、调整单格外观、选择桌面项目或其他本机文件均在主设置中完成。 |
| 文件与堆栈 | 图标和列表都支持按插入位置拖排，多选保持相对顺序，调整后自动转为手动排序。可按类型或扩展名叠放，也可用选择的项目创建堆栈。 |
| 格子外观 | 格子与搜索共用独立主题，保留材质、透明度、密度、标题栏及动画设置。修正格外图标缩放导致的彩色轮廓。单格可覆盖底色、透明度和图片。 |
| 胶囊与布局 | 按比例查看各显示器与格子，自动排布时保留锁定位置和隐藏格子。支持固定到所在屏幕、整批移屏、断屏临时回落或收起。胶囊栏可联动拖动、同屏调整顺序和恢复按位置排列，顺序不影响归类优先级。 |
| 桌面整理 | 按类型预览快捷方式、文档、图片、音视频、应用程序、压缩包、文件夹和其他文件。可勾选项目、指定已有目标或新建同类格子。按规则预览与自动整理支持排除项，跳过隐藏、系统、临时文件和已有分组。 |
| 搜索与维护 | 默认 `Ctrl+Alt+F` 可修改或清除。按全部、应用、文件夹、文件和收藏筛选，支持本机来源开关、结果上限、打开位置与复制路径。可另存布局、手动保留快照或开启定时快照。 |

普通格子仅保存原路径。拖入、跨格、按类型归类、粘贴文件引用、移出和移除格子均不复制、搬走或删除原件。暂时缺失的快捷方式保留引用，同路径重新生成后可回到原格。不同路径的同名项目仍按各自路径区分。映射格子展示真实目录，目录里的明确文件操作与普通格子归类分开处理。老版本已搬入收纳目录的文件保持不动，用户可从原有历史入口核对并恢复。

- 普通格内用 `Shift+F10` 打开选择菜单，`Ctrl+Shift+Home/End` 移到最前或最后，`Delete` 仅移出引用。拒绝将剪切作为普通格子粘贴来源。可在设置中撤销最近一次可撤销的布局操作。
- 搜索格子打开格子搜索窗口。用 `Ctrl+1～5` 切换分类，`Ctrl+D` 收藏或取消收藏，`Alt+Enter` 打开位置。`=` 开头可计算四则、括号和百分数，直接输入常见日期仍查文件。`>` 只列出格子内部指令。收藏最多 30 条，最近搜索默认关闭，开启后只在本次运行中保留最近 12 条。
- 临时显隐默认无快捷键，可在「胶囊与布局」录入。隐藏时保留窗口和图标，暂停格子则交还 Explorer 图标层。日常刷新复用现有窗口，显示器组合稳定变化、Explorer 重启或持续无法核实图标坐标时仍会重新交接。
- 本机定时快照默认关闭。开启后可选每 1、6、24 小时检查和轮换 3、5、10 份，仅布局有变更时保存。调小份数保留旧槽位。恢复时核对时间与内容，布局损坏时保留原件。布局导入或撤销不会替换本机快捷键、搜索收藏、定时快照策略和本机搜索权限。

### 对照范围

功能格子只接入搜索。随记、待办、天气、音乐、剪贴板采集、云同步及独立程序的语言、启动、静默和更新设置均排除。文件收纳目录、自动剪切搬移、远程 URL 下载、执行任意脚本和改写系统桌面双击或 Win+D 行为不纳入格子。搜索格子复用一个搜索窗口，未照搬多种嵌入式搜索面板和其他功能格子专属指令。

### 本版验证

- 模型与主设置请求覆盖原路径及内容不变、多选排序、同时间请求、失效选择、透明图标边缘、显示器断开与回接、定时快照轮换和同时间替换检测、损坏恢复及撤销。
- 隔离的隐藏 Windows 桌面覆盖 WinUI 菜单、图标和列表排序、F5 后原窗口复用、显隐、实际窗口定位、胶囊交换顺序及退出。另一组隔离测试覆盖引用拖放、折叠、标签、目录映射、搜索和导入。
- 前端交互覆盖设置导航、分类、快捷键、快照确认与独立主题。布局抽查覆盖 640 和 990 像素宽度。构建和验收入口见 [WinUI 说明](../src-tauri/desktop-grid-winui/README.md)。

真实 Explorer 上的物理鼠标多选拖动、第三方软件更新快捷方式、不同壁纸和缩放的边缘、资源管理器重启及混合缩放多屏热插拔仍需实机复核。以下为旧版对照与历史证据，其中的缺项数、收纳目录及设置分类不代表本版状态。

## 历史基线

基线取自 DeskBox 固定提交 `4cae1d4ebb0e416af7d66a764f52f6ccaafdda3a` 与 SoulDesk 0.5.11 的 DeskBox 设置版。这里只登记原来标为「暂未接入」的内容。需要显示器、选区或目录的命令还受当前上下文影响。

基线共 106 个设置条目。本次为 69 个条目接上控件或已有操作入口，37 个条目仍使用原有禁用提示。以下状态表示代码接入范围，验收证据另列。

## 菜单

| 入口 | 缺项 | DeskBox 源码 | 验收 |
| --- | --- | --- | --- |
| 托盘 | 打开收纳目录、更新入口 | `App.Tray.cs` | 已接入打开整理使用的本地收纳目录。更新仍由 SoulDesk 宿主管理。 |
| 格子标题与空白处 | 边框样式、标题栏样式、文字与可读性、图标大小 | `ContentWidgetWindow.Commands.cs`、`FileSurfaceContent.SelectionAndMenus.cs` | 已接入边框、标题栏、文字模式及颜色、图标大小。覆盖值写入该格子的布局。 |
| 文件右键 | 打开方式、以管理员身份运行、解压、压缩、剪切、复制、创建快捷方式、回收站、重命名、系统菜单 | `Controls/FileItemMenuBuilder.cs` | 已接入打开方式、以管理员身份运行、复制、创建快捷方式、压缩，以及目录映射中的 ZIP 解压。剪切、引用文件解压、回收站、重命名及资源管理器原生右键仍待接入。 |

## 设置基线

### 性能与资源

参考 `Views/SettingsWindow.xaml` 中的 `PerformanceSettings` 分区。

- 性能模式（`Settings.Performance.Mode.Title`） · 待接入
- 可见闲置后台维护（`Settings.Performance.VisibleIdleCleanup.Title`） · 待接入
- 隐藏后缓存回收（`Settings.Performance.HiddenCleanup.Title`） · 待接入
- 隐藏后清理范围（`Settings.Performance.HiddenScope.Title`） · 待接入
- 缓存容量（`Settings.Performance.CacheBudget.Title`） · 待接入
- 空闲时压缩内存占用（`Settings.Performance.IdleWorkingSetTrim.Title`） · 待接入
- 隐藏后立即释放内存(实验性)（`Settings.Performance.ImmediateHiddenWorkingSetTrim.Title`） · 待接入
- 操作结束后压缩内存占用（`Settings.Performance.QuiescenceWorkingSetTrim.Title`） · 待接入

### 外观

参考 `Views/SettingsWindow.xaml` 中的 `Appearance` 分区。

- 应用主题（`Settings.Theme.Title`） · 已接入
- 托盘图标（`Settings.TrayIcon.Title`） · 待接入
- 主题色来源（`Settings.Accent.Source.Title`） · 已接入
- 主题色（`Settings.Accent.Title`） · 已接入

### 胶囊模式

参考 `Views/SettingsSections/CapsuleModeSettingsSection.xaml` 中的 `CapsuleMode` 分区。

- 展开后的宽度（`Settings.Capsule.WidthMode.Title`） · 已接入
- 展开方向（`Settings.Capsule.ExpansionDirection.Title`） · 已接入
- 收起后显示（`Settings.CompactContent.Title`） · 已接入
- 组合排列（`Settings.Capsule.ArrangementDetails.Title`） · 已接入
- 悬停响应（`Settings.Capsule.HoverResponse.Title`） · 已接入
- 悬停展开延迟（`Settings.Capsule.ExpandDelay.Title`） · 已接入
- 移出收起延迟（`Settings.Capsule.CollapseDelay.Title`） · 已接入
- 展开与收起动画（`Settings.Capsule.Animation.Title`） · 已接入
- 过渡时长（`Settings.Capsule.AnimationDuration.Title`） · 已接入
- 隐藏具体内容（`Settings.CompactPrivacy.Title`） · 已接入

### 格子组

参考 `Views/SettingsWindow.xaml` 中的 `WidgetGroups` 分区。

- 标题栏布局（`Settings.WidgetGroupNavigation.Title`） · 已接入
- 名称显示（`Settings.WidgetGroupTitle.Title`） · 已接入
- 切换动画（`Settings.WidgetGroupSwitchAnimation.Title`） · 已接入
- 滚轮切换（`Settings.WidgetGroupWheel.Title`） · 已接入
- 鼠标移入自动切换（`Settings.WidgetGroupHover.Title`） · 已接入

### 文件格子

参考 `Views/SettingsSections/FileWidgetSettingsSection.xaml` 中的 `AppearanceDetail` 分区。

- 文件夹打开方式（`Settings.FileWidget.FolderOpenBehavior.Title`） · 已接入
- 桌面原版右键菜单（`Settings.FileWidget.SystemContextMenu.Title`） · 待接入

### 快捷与交互

参考 `Views/SettingsWindow.xaml` 中的 `Interaction` 分区。

- 格子层级（`Settings.WidgetLayerMode.Title`） · 待接入
- 全局快捷键（`Settings.GlobalHotkey.Title`） · 待接入
- 自定义快捷键（`Settings.GlobalHotkey.CustomTitle`） · 待接入
- 按 Win+D 后（`Settings.ShowDesktopBehavior.Title`） · 待接入
- 打开方式（`Settings.OpenMethod.Title`） · 已接入
- 格子吸附（`Settings.ResizeSnap.Title`） · 已接入
- 格子间距（`Settings.WidgetSnap.Spacing.Title`） · 已接入
- 双击桌面空白区域（`Settings.DesktopDoubleClick.Title`） · 待接入

### 显示器与格子

参考 `Views/SettingsSections/DisplaySettingsSection.xaml` 中的 `Displays` 分区。

- 显示器与格子（`Settings.Displays.Title`） · 已接入管理入口，显示器拓扑图仍待接入
- 全部移到此显示器（`Settings.Displays.MoveAll`） · 已接入
- 新格子的显示器（`Settings.Displays.NewWidgets.Header`） · 已接入
- 显示器断开时（`Settings.Displays.Disconnect.Header`） · 待接入

### 文件显示

参考 `Views/SettingsWindow.xaml` 中的 `FileDisplaySettings` 分区。

- 显示文件后缀名（`Settings.ShowFileExtensions.Title`） · 已接入
- 排除快捷方式 .lnk（`Settings.HideShortcutExtension.Title`） · 已接入
- 图片和视频只显示图标（`Settings.ShowImageFilesAsIcons.Title`） · 已接入
- 隐藏快捷方式小箭头（`Settings.HideShortcutArrow.Title`） · 已接入
- 列表详细信息（`Settings.ListDetails.Title`） · 已接入
- 显示路径提示（`Settings.FilePathTooltips.Title`） · 已接入
- 文件名宽度（`Settings.FileNameWidth.Title`） · 已接入
- 文件名行数（`Settings.FileNameLines.Title`） · 已接入

### 收纳文件夹

参考 `Views/SettingsWindow.xaml` 中的 `ManagedStorage` 分区。

- 已关闭格子的收纳文件夹（`Settings.ManagedStorage.ListTitle`） · 待接入

### 文件叠放

参考 `Views/SettingsWindow.xaml` 中的 `FileStackSettings` 分区。

- 展开方式（`Settings.FileStacks.OpenMode.Title`） · 已接入
- 弹窗布局（`Settings.FileStacks.PopoverLayout.Title`） · 已接入
- 弹窗视觉样式（`Settings.FileStacks.PopoverStyle.Title`） · 已接入
- 自动叠放（`Settings.FileStacks.Auto.Title`） · 已接入
- 自动叠放数量（`Settings.FileStacks.Threshold.Title`） · 已接入
- 分组方式（`Settings.FileStacks.GroupBy.Title`） · 已接入
- 未匹配文件（`Settings.FileStacks.Unmatched.Title`） · 已接入
- 叠放内排序（`Settings.FileStacks.OrderBy.Title`） · 已接入

### 桌面整理

参考 `Views/SettingsSections/DesktopOrganizationSettingsSection.xaml` 中的 `DesktopOrganizationSettings` 分区。

- 撤消（`DesktopOrganization.Notification.Undo`） · 可打开整理历史并选记录撤回
- 设置自动整理（`DesktopOrganization.Auto.SetupTitle`） · 可打开整理页，沿用现有自动整理开关
- 整理时机（`DesktopOrganization.Auto.Interval.Title`） · 已接入
- 整理到此格子（`DesktopOrganization.Rule.Enable.Title`） · 可编辑所选格子规则，沿用现有匹配语法
- 自定义扩展名（`DesktopOrganization.Rule.Extensions`） · 可编辑所选格子规则，沿用现有扩展名匹配语法

### 搜索

参考 `Views/SettingsSections/SearchSettingsSection.xaml` 中的 `SearchSettings` 分区。

- 搜索快捷键（`Settings.Search.Hotkey.Title`） · 待接入
- 自定义搜索快捷键（`Settings.Search.Hotkey.CustomTitle`） · 待接入
- DeskBox 内容（`Settings.Search.Scope.DeskBox`） · 待接入
- 推荐内容（`Settings.Search.Recommendations.Title`） · 待接入
- 默认结果分类（`Settings.Search.DefaultTab.Title`） · 待接入
- 推荐应用图标动效（`Settings.Search.IconAnimation.Title`） · 待接入

### 窗口材质与边框

参考 `Views/SettingsWindow.xaml` 中的 `AppearanceMaterialSettings` 分区。

- 窗口材质与边框（`Settings.Material.Title`） · 已接入
- 背景透明度（`Settings.Opacity.Title`） · 已接入
- 材质浓度（`Settings.MaterialIntensity.Title`） · 已接入
- 格子文字（`Settings.WidgetForeground.Title`） · 已接入
- 文字阴影（`Settings.TextShadow.Title`） · 已接入
- 背景模式（`Settings.WidgetBackground.Mode.Title`） · 已接入
- 背景图片（`Settings.WidgetBackground.Image.Title`） · 已接入
- 契合度（`Settings.WidgetBackground.Fit.Title`） · 已接入
- 背景明暗（`Settings.WidgetBackground.Dim.Title`） · 已接入
- 独立背景（`Settings.WidgetBackground.PerWidget.Title`） · 已接入
- 边框颜色（`Settings.BorderColor.Title`） · 已接入
- 边框样式（`Settings.Border.Title`） · 已接入
- 格子圆角（`Settings.Corner.Title`） · 已接入
- 透明效果(系统)（`Settings.SystemTransparency.Title`） · 待接入
- 窗口阴影(系统)（`Settings.WindowShadow.Title`） · 待接入

### 显示密度

参考 `Views/SettingsWindow.xaml` 中的 `AppearanceDensitySettings` 分区。

- 显示密度（`Settings.Density.Title`） · 已接入
- 整体密度（`Settings.Density.Scale.Title`） · 已接入
- 文字大小（`Settings.TextSize.Title`） · 已接入
- 图标大小（`Settings.IconSize.Title`） · 已接入
- 横向间距（`Settings.HorizontalSpacing.Title`） · 已接入
- 纵向间距（`Settings.VerticalSpacing.Title`） · 已接入

### 格子窗口与标题栏

参考 `Views/SettingsWindow.xaml` 中的 `AppearanceWindowSettings` 分区。

- 格子标题图标（`Settings.WidgetTitleIcon.Title`） · 已接入
- 展示格子标题样式（`Settings.DisplayWidgetChrome.Title`） · 待接入
- 内容格子标题样式（`Settings.InteractiveWidgetChrome.Title`） · 已接入
- 默认宽度（`Settings.DefaultWidth.Title`） · 已接入

### 显示与隐藏动画

参考 `Views/SettingsWindow.xaml` 中的 `AppearanceAnimationSettings` 分区。

- 显示与隐藏动画（`Settings.Group.Animation.Title`） · 待接入
- 显示动画（`Settings.Animation.Effect.Title`） · 待接入
- 动画速度（`Settings.Animation.Speed.Title`） · 待接入
- 滑动方向（`Settings.Animation.Direction.Title`） · 待接入
- 缓动强度（`Settings.Animation.Easing.Title`） · 待接入
- 错峰滑动（`Settings.Animation.Stagger.Title`） · 待接入

### 已单独设置的格子

参考 `Views/SettingsWindow.xaml` 中的 `CapsuleOverridesSettings` 分区。

- 全部恢复跟随全局（`Settings.Capsule.Overrides.ResetAll.Title`） · 已接入

### 设置与内容备份

参考 `Views/SettingsWindow.xaml` 中的 `BackupRestoreSettings` 分区。

- 自动备份（`Settings.DataBackup.AutomaticBackup.Title`） · 待接入
- 备份间隔（`Settings.DataBackup.AutomaticBackupInterval.Title`） · 待接入
- 保留快照份数（`Settings.DataBackup.AutomaticBackupRetention.Title`） · 待接入
- 备份目录（`Settings.DataBackup.AutomaticBackupDirectory.Title`） · 待接入
- 本机快照（`Settings.DataBackup.Snapshots.Title`） · 待接入

## 宿主与其他组件入口

「常规」里的语言、自启动、启动方式、静默启动和新手引导属于整应用。「功能格子」下的随记、待办、音乐、天气、个人看板为独立组件。「诊断与维护」中的云备份、附件巡检及「关于」中的升级与发布说明需要宿主能力。相关入口按原版保留。

## 验收顺序

以下是当时版本的流程。当前发布前的实测选择和记录方式见[验收环境与记录](#验收环境与记录)。

1. 编译 WinForms 引擎和 WinUI 界面，检查旧布局和新设置的读写。
2. 在隔离桌面打开实际控件，核对已接入、暂未接入及因当前对象不可用三类状态。
3. 在隔离 Windows 的真实 Explorer 核对拖放、菜单配置、停用后原生图标和源文件。
4. 只对通过上述验证的版本生成本地安装包。

## 本轮验证结果

- 格子引擎和 WinUI 编译通过。模型检查覆盖旧布局读写、设置导出、无效选项拦截及原文件引用。隐藏桌面打开了 30 个设置页，并通过实际控件保存了胶囊排列和文件后缀名选项。
- 两轮真实 Explorer 都通过了展开与折叠格子的拖动、快捷方式拖入及退出后恢复原生图标。通过的用例中，测试项目的原路径、属性与内容散列一致。
- 首轮综合用例确认了自定义堆栈、标题图片及背景图、主屏绑定、Ctrl 联动拖动与胶囊贴底。原文件搬移用例未打开搬移预览。
- 第二轮综合用例在 Ctrl 联动通过之后，测试程序发出的收起模式请求与桌面刷新产生版本冲突。验收脚本现可识别该冲突并重取一次布局状态，综合用例尚未复测通过。
- 多显示器拓扑变化、原文件搬移回退以及逐项文件右键命令仍需验收。本轮未生成安装包。

本地验收日志位于 `artifacts/desktop-icons-handoff-probe/vm/ExplorerPreferences-candidate1.log` 和 `artifacts/desktop-icons-handoff-probe/vm/ExplorerPreferences-candidate2.log`。隔离 Windows 已关机并恢复原登录脚本。

## 2026-11-26 已接入功能专项验收

下表记录修复前的专项验收结果。修复后的结论见下节。

| 项目 | 结果 | 证据 |
| --- | --- | --- |
| 设置存储与默认值 | 通过 | 63 个存储键共验证 163 个有效值写入、发布和重新打开。每个键均验证了无效值拦截和恢复默认，另核对新格子显示器与独立外观覆盖。 |
| WinUI 设置与标题菜单 | 通过所测范围 | 隐藏桌面打开 30 个设置页，实际操作了胶囊排列和显示文件后缀名开关。标题菜单构建了 61 项，包含边框、标题样式、文字与可读性、显示器绑定。 |
| 格子在真实 Explorer 中的显示与交互 | 通过所测范围 | 两轮专项均验证自定义堆栈、标题图标、背景图、主屏绑定、Ctrl 联动拖动、胶囊贴底及文件后缀名即时生效。 |
| 原文件搬移与整理历史 | 通过 | 两轮专项均验证测试文件离开原路径、写入收纳目录并产生历史记录。撤回后重新出现在原路径，文件内容一致。 |
| 文件右键复制与创建快捷方式 | 通过 | 首次通过界面自动化调用复制时未读到文件列表。使用真实鼠标复测后，Windows 剪贴板包含样本文件路径，快捷方式成功生成，原文件内容一致。退出后原生图标恢复。 |
| 标签切换 | 未通过 | 切换成功写入布局并更新标题，随后旧窗口句柄失效。窗口清理用窗口和内容的元组匹配，替换内容时误关闭了本应复用的窗口。 |
| 合组和拆分 | 未完成界面验收 | 两轮都定位不到可操作的标题菜单入口，未触发合组和拆分。已有数据模型检查通过。 |
| 整理结束后的退出 | 未通过 | 第一轮在整理历史仍打开时停止宿主，Explorer 已复原，格子引擎记录空引用异常。第二轮整理后旧窗口句柄失效，追加的文件菜单检查在退出步骤前提前结束。 |

压缩、解压、打开方式和管理员启动尚未逐项实测。专项验收结论为部分通过。

验收日志位于 `artifacts/desktop-icons-handoff-probe/vm/` 下的 `ExplorerPreferences-accept1.log`、`ExplorerPreferences-accept2.log`、`ExplorerPreferences-file-menu1.log`、`ExplorerPreferences-file-menu2.log`。

## 2026-11-26 修复后回归

- 标签切换按窗口身份判断是否需要关闭。真实 Explorer 上切换标签后保留原窗口，手动收起后保留当前标签。
- 整理预览和确认时重新读取桌面文件。真实 Explorer 在接管后新建样本文件，预览找到该文件并搬移成功。从历史撤回后，原路径和内容一致。
- 宿主退出时先交还 Explorer，再结束整理历史对话框及其消息循环。真实 Explorer 用例保持历史窗口打开，停止宿主后引擎正常退出，原生桌面图标恢复。
- 合组和拆组均通过实际菜单完成。合组保留目标窗口，切换活动标签继续复用该窗口，拆出当前标签后两个格子仍保留各自的文件引用。

同一构建在隔离 Windows 的真实 Explorer 上通过 6 项回归，覆盖标签切换与手动折叠、展开和折叠状态下的拖动、菜单合组与拆分、整理及退出、快捷方式从胶囊边缘拖入。每项都核对退出后图标可用，以及测试文件的原路径、属性和 SHA-256。模型和隐藏 WinUI 桌面的相关回归也通过。

最终回归日志和二进制散列位于 `artifacts/desktop-icons-handoff-probe/vm/ExplorerGridRepair-final.log`。

## 2026-12-04 安装版验收

同日有两份 0.5.18 构建。结论按安装后宿主的 SHA-256 区分。

| 构建 | 已验证的场景 | 缺口 |
| --- | --- | --- |
| 主设置整合候选，`F0D18247004F972A8F62F8715A5930F8D6E7E59E5245C561100690DED11A6B4C` | 隔离 Windows 11 的真实 Explorer 上检查主托盘入口、独立托盘移除、暂停保存、再启用、Explorer 重启、强制结束及样本文件完整性。 | 暂停恢复后及正常退出后各一次自动双击未启动样本，原图标与命中位置已恢复。该轮只有单显示器。 |
| 输入修复候选，`AF1DAC1FEDD6961CCE8AFAD1EA01E35E3BB16768D7EADA4C50535E9829FBF215` | 同一安装版在真实 Explorer 的隔离 Windows 11 中通过 18 项硬件鼠标输入检查，覆盖原生与格子投影图标单击、双击及空白双击。原机随后使用保留数据方式覆盖安装，组件登记、设置、警报、自选和格子布局核对一致。 | 原机物理鼠标复测未记录通过。该次输入结果不覆盖本轮混合缩放，也不证明跨 Windows 用户恢复凭据。 |

前一轮摘要原名为 `artifacts/desktop-grid-vm-acceptance-449131f0/验收报告.md`。输入修复的原始访客结果为同目录 `guest-serial-round21.log`，结束状态为 `native=True managed=True`、访客退出码 0。旧构建的已知失败和后续通过均保留，用于继续验证当前分支。

后续 `73cc85f` 整合六组主设置和行情恢复改进。全新电脑按 [WinUI 安装包流程](../src-tauri/desktop-grid-winui/README.md)重建本轮候选，并用实际版本复验。

## 0.5.17 与 DeskBox 1.5.9 的历史功能差距

对照以当时已安装的 0.5.17 x64 完整包、宿主 `7c0a898` 和固定 DeskBox 提交 `4cae1d4` 为基线。读取了源码、安装文件及既有隔离日志。后续主设置整合和鼠标修复以上一节记录为准。这里保留原对照中尚需复核的能力，供接手时定位。 [SoulDesk 基线提交](https://github.com/Cosmocraft996/SoulDesk/commit/7c0a89866908b3ddf792427ff5731d62a1c1b4d6) · [DeskBox 基线](https://github.com/Tianyu199509/DeskBox/releases/tag/v1.5.9)

| 范围 | 当时的现状与下一次复核入口 |
| --- | --- |
| 普通格子与映射格子 | 普通格子保存桌面项目引用，可释放引用或换格，映射格子显示实际目录。外部应用拖入任意文件、远程 URL、跨盘、拖到应用快捷方式及修饰键语义仍有差距。 |
| 文件命令 | 映射目录提供粘贴、新建文件夹和 ZIP 解压等入口。压缩格式、混合多选、框选及剪切粘贴的实际行为需按格子类型逐项验收。当时菜单禁用重命名和删除，上游 `F2`、`Delete`、`Shift+Delete` 路径仍值得核对，复测只用隔离样本并观察原文件是否改变。 |
| 胶囊、屏幕与布局 | 已有横纵胶囊栏、显示器绑定和组合布局记忆。整栏拖动和排序、全边缘吸附与视觉反馈、真实设备混合缩放、全屏改分辨率，以及屏幕拓扑预览和编号覆盖层仍有差距。 |
| 分类与搜索 | 整理预览按现有格子规则，可用通配符及扩展名；自动整理在文件稳定后保存引用。搜索查询格子、桌面、开始菜单和本机索引，可接 `es.exe`，重点待补的是搜索历史、收藏、筛选及独立搜索格。 |
| 原版功能格与维护 | 原版随记、待办、时光、天气和音乐属于独立能力。SoulDesk 的已有同类组件各自管理数据；格子的 WebDAV、附件巡检、自动快照、拖拽诊断及资源策略未纳入该版完整范围。 |
| 安装与资源对照 | SoulDesk 完整包使用 x64 NSIS、自包含 WinUI。原对照未在等功能、等负载下比较内存、拖动刷新率和空闲资源。 |

设置差异由[目录提取脚本](../scripts/export-deskbox-settings.py)、[主设置目录映射](../scripts/desktop-grid-catalog.ts)和[格子设置请求](../src-tauri/desktop-grid/HostSettings.cs)共同定位。使用实际验收包复测时同时记录宿主和格子渲染器散列。
