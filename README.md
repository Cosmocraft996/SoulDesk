# SoulDesk · 桌面组件

SoulDesk 是 Windows 桌面组件宿主。独立组件常驻桌面，快捷键和侧边面板提供快速访问，管理窗口负责添加、设置和维护。币安公开行情与本地价格警报是首个完整业务。

## 当前版本

| 入口 | 版本与范围 |
| --- | --- |
| GitHub 正式安装包 | [最新 Windows x64 安装包](https://github.com/Cosmocraft996/SoulDesk/releases/latest)。升级前请保留应用数据，安装期间价格警报会暂停。 |
| [宿主 0.5.40](https://github.com/Cosmocraft996/SoulDesk/releases/tag/v0.5.40) | 修复侧边面板挂件被其他窗口挡住后无法自动恢复置顶的问题。恢复时保留挂件位置和当前窗口焦点。[操作与验收](docs/12-面板交互与自动更新.md#2026-12-18-侧边挂件置顶恢复) |
| 行情与验收 | 恢复步骤、资源测量和兼容性检查见 [0.5.24 常驻警报与桌面格子改进](docs/25-常驻警报与桌面格子改进.md)。布局快照与行情预览见 [0.5.22 体验与回归](docs/24-0.5.22体验与回归.md)。完整安装、单托盘及桌面图标恢复基线见 [0.5.21 集成验收](docs/23-完整安装包与集成验收.md)。 |
| 官方行情组件 | 0.3.38 需要宿主 0.5.20 或更高版本。先更新宿主，再从组件广场升级行情组件，沿用原实例、自选和价格警报。[维护和重建入口](docs/22-换机与维护指南.md#行情组件维护) |
| 桌面格子 | 从「设置 → 桌面格子」或主托盘进入。格子主题独立，默认用 `Ctrl+Alt+F` 搜索。临时显隐快捷键、最近搜索和定时快照可按需开启。[使用与兼容性](docs/桌面格子-DeskBox补齐清单.md) · [WinUI 完整包要求](src-tauri/desktop-grid-winui/README.md) |

新安装从「设置 → 组件管理 → 官方广场」获取组件，也可在「组件库」导入本地 ZIP。新组件默认添加到侧边面板当前分组，可从组件工具栏放到桌面。默认快捷键为 `Shift+Space`。

将鼠标移到桌面或侧栏的组件上，打开「… → 透明度」，拖动预览，松开自动保存。同一组件的多个实例各自记忆。若调到 100% 后找不到组件，可在「设置 → 组件管理 → 已添加」展开对应实例，将透明度调回 0%。

## 获取源码与开始开发

在 Windows x64 上使用 Git、Node.js 24、pnpm 11.25.0、Rust 1.92.0、MSVC C++ 工具链、Windows SDK 和 WebView2 Runtime。新电脑准备、完整安装包和发布权限见[换机与维护指南](docs/22-换机与维护指南.md)。

```powershell
git clone --recurse-submodules https://github.com/Cosmocraft996/SoulDesk.git
Set-Location SoulDesk
pnpm install --frozen-lockfile
pnpm check
pnpm test:web
pnpm dev
```

`pnpm dev` 默认使用项目内的隔离数据。可运行 `pnpm test` 检查前端和 Rust，`pnpm build:web` 生成前端资源。`pnpm dev:web` 可预览网页布局。正式安装包、测试程序和签名配置见[构建与验收](docs/22-换机与维护指南.md#构建与验收)。

## 三个仓库

| 仓库 | 职责 |
| --- | --- |
| [SoulDesk 宿主](https://github.com/Cosmocraft996/SoulDesk) | Windows 窗口与系统权限、行情和警报后台、组件 SDK、安装器及隔离测试。 |
| [SoulDesk 组件广场](https://github.com/Cosmocraft996/SoulDesk-Widgets) | 可安装组件源码与 ZIP、对外发布、签名目录和广场页面。 |
| [组件开发 Skill](https://github.com/Cosmocraft996/Souldesk-Widget-Skill) | 组件设计、构建和隔离验证流程。宿主通过 `.agents/skills/souldesk-widget` 子模块固定版本。 |

开发组件时将广场仓库与宿主放在同一父目录，并在 Codex 中从宿主项目使用 `$souldesk-widget`。单独克隆宿主后，可用 `git submodule update --init -- .agents/skills/souldesk-widget` 补齐技能。

## 文档入口

| 主题 | 文档 |
| --- | --- |
| 开发约定与换机 | [AGENTS.md](AGENTS.md)、[换机与维护指南](docs/22-换机与维护指南.md) |
| 产品决策与架构 | [需求与验收基线](docs/01-需求文档-PRD.md)、[技术实施方案](docs/02-技术方案与Codex实施指南.md)、[参考项目审计与需求确认](docs/03-参考项目源码审计与需求确认.md) |
| 组件接口与权限 | [组件 SDK](sdk/README.md)、[宿主运行资源](src-tauri/component-assets/README.md)、[本地资源授权](docs/17-本地资源权限细分.md)、[公开内容与图片权限](docs/18-公开内容来源与图片权限.md) |
| 窗口、安装及升级 | [面板交互与自动更新](docs/12-面板交互与自动更新.md)、[桌面格子对照与验收](docs/桌面格子-DeskBox补齐清单.md)、[品牌视觉](docs/21-品牌视觉规范.md) |
| 项目历史 | [实施时间线与完整文档索引](docs/22-换机与维护指南.md#实施时间线与文档索引) |

应用数据目录可在设置中查看。源码、锁文件和公开测试夹具通过 Git 移交。个人配置、实际数据、构建输出和签名材料各自按[迁移范围](docs/22-换机与维护指南.md#迁移范围与本地资料)处理。
