using System;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Windows.Forms;

namespace SoulDesk.DesktopGrid
{
    public sealed class GridHostRequest
    {
        public string Id, Action, Key, Value, Box, Tab;
        public GridFileChoice[] Selection;
        public GridStackRule Rule;
    }

    public sealed class GridFileChoice
    {
        public string Path, Name, Tab, Group;
    }

    internal sealed class GridHostReply
    {
        public string Id, Error;
        public object State;
    }

    // 主设置窗口和格子菜单共用格子进程的布局存储，并在同一消息线程上提交修改。
    internal sealed class GridHostSettings
    {
        private readonly GridApplication app;
        private readonly string root, requestPath, replyPath;
        private bool commandOpen;
        private GridHostRequest focus;
        private byte[] pendingReply;
        private Action afterReply;
        private DateTime retryUntil;

        internal GridHostSettings(GridApplication app, string root, string directory)
        {
            this.app = app;
            this.root = root;
            requestPath = Path.Combine(directory, "request.json");
            replyPath = Path.Combine(directory, "reply.json");
        }

        internal void Focus(string page, string action, string tabId)
        {
            focus = new GridHostRequest { Value = page, Key = action, Tab = tabId };
        }

        private GridHostRequest TakeFocus(GridHostRequest request)
        {
            if (request.Action != "read" || request.Key != null || focus == null || request.Value != focus.Value)
                return null;
            var navigation = focus;
            focus = null;
            // 菜单打开设置期间，标签可能已拆出、合组或被删除。按现有归属定位，过期的选择只忽略一次。
            var box = app.Store.State.Boxes.FirstOrDefault(item => item.Tabs.Any(tab => tab.Id == navigation.Tab));
            if (box == null) return navigation.Tab == null && navigation.Key != "pick" ? navigation : null;
            navigation.Box = box.Id;
            return navigation;
        }

        internal void HandleRequest(GridManager manager)
        {
            if (!File.Exists(requestPath))
            {
                if (pendingReply != null && DateTime.UtcNow < retryUntil) SendReply();
                else { pendingReply = null; afterReply = null; }
                return;
            }
            var request = LocalJson.TryRead<GridHostRequest>(requestPath, consume: true);
            Guid id;
            if (request == null || !Guid.TryParseExact(request.Id, "N", out id))
                return;

            // 宿主同一时间只等一个请求。后续请求到达后，过期操作不能再打开选择器。
            afterReply = null;
            retryUntil = DateTime.UtcNow.AddMilliseconds(request.Action == "status" ? 1500 : 7500);
            var reply = new GridHostReply { Id = request.Id };
            try
            {
                Action action = null;
                if (request.Action == "resume") app.ResumeIfEnabled();
                if (request.Action == "status" || request.Action == "resume")
                    reply.State = new { app.Phase };
                else
                {
                    action = Handle(request, manager);
                    reply.State = Snapshot(request, TakeFocus(request));
                }
                pendingReply = LocalJson.Encode(reply);
                afterReply = action;
            }
            catch (IOException error) { ReplyError(request, error); }
            catch (InvalidDataException error) { ReplyError(request, error); }
            catch (UnauthorizedAccessException error) { ReplyError(request, error); }
            catch (InvalidOperationException error) { ReplyError(request, error); }
            SendReply();
        }

        private void ReplyError(GridHostRequest request, Exception error)
        {
            pendingReply = LocalJson.Encode(new GridHostReply { Id = request.Id, Error = error.Message });
        }

        private void SendReply()
        {
            // 保存成功后回复文件可能被短暂占用。只重发这份结果，绝不重复执行命令。
            try { LocalJson.WriteBytes(replyPath, pendingReply); }
            catch (IOException) { return; }
            catch (UnauthorizedAccessException) { return; }
            pendingReply = null;
            var action = afterReply;
            afterReply = null;
            if (action == null) return;
            commandOpen = true;
            app.Post(() =>
            {
                try { action(); }
                catch (IOException error) { app.Report(error.Message); }
                catch (InvalidDataException error) { app.Report(error.Message); }
                catch (UnauthorizedAccessException error) { app.Report(error.Message); }
                catch (InvalidOperationException error) { app.Report(error.Message); }
                finally { commandOpen = false; }
            });
        }

        private object Snapshot(GridHostRequest request, GridHostRequest navigation)
        {
            var state = app.Store.State;
            var picker = navigation != null && navigation.Key == "pick" ? navigation : request;
            var displays = app.DisplayChoices();
            bool maintenance = request.Value == "grid-extras" || request.Key == "snapshot-save" ||
                request.Key == "snapshot-restore" || request.Key == "backup-count" ||
                request.Key == "backup-hours" || request.Key == "restore-timed";
            var plan = request.Value == "grid-layout" || request.Action != "read" ? app.DisplayPlan(displays) : null;
            return new
            {
                Focus = navigation,
                Choices = !app.Store.NeedsRecovery && request.Action == "read" && picker.Key != null ? Choices(picker) : null,
                HasHistory = File.Exists(Path.Combine(root, "organization-history.json")),
                app.Active, app.CanEnable, app.Status, app.Hotkey, app.Isolated, app.Phase,
                ResumeEnabled = GridActivation.Saved(root),
                app.VisibilityHotkey, app.QuickHidden, app.Options,
                CanUndo = app.Store.CanUndo, Snapshot = maintenance ? app.Store.Snapshot : null,
                app.BackupError,
                AutomaticBackups = maintenance || app.Store.NeedsRecovery ? app.Store.AutomaticBackups() : null,
                app.Store.NeedsRecovery, app.Store.RecoveryBlocked, app.Store.RecoveryBackup, app.Store.RecoverySnapshot,
                state.AutoSort, state.IncludePublic, state.SearchIndexed, state.EverythingCli,
                state.DefaultCollapseMode, state.CapsuleBar, state.CapsuleSpacing, state.CoordinatedMove,
                state.NewWidgetMonitor, state.Preferences, state.StackRules,
                PreferenceRows = GridPreferences.Rows.Where(row => row.Row != null).ToArray(),
                Displays = displays,
                Overview = plan == null ? null : plan.Select(item => new { item.Box.Id, Monitor = item.Display.Id,
                    item.Offline, item.X, item.Y, item.Width, item.Height }).ToArray(),
                CapsuleGroups = plan == null ? null : app.CapsuleGroups(plan),
                CapsuleOrdered = state.CapsuleOrder.Count > 0,
                Boxes = state.Boxes.Select(box => new
                {
                    box.Id, Name = box.Current().Name, box.Active, box.Hidden, box.DisplayMode, box.Color,
                    OpacityOverride = box.OpacityOverride,
                    box.BoundMonitor, box.LocksPosition, box.LocksSize, box.ExpansionDirection, box.CapsuleWidth,
                    box.GroupNavigation, box.GroupTitleDisplay, box.GroupWheel, GroupHover = box.GroupHoverOverride ??
                        (box.GroupHover ? (bool?)true : null),
                    Tabs = box.Tabs.Select(tab => new
                    {
                        tab.Id, tab.Name, tab.Search, Mapped = tab.Folder != null, tab.Folder, tab.List, tab.IconSize, tab.Sort,
                        tab.Descending, tab.Rules, Count = tab.Items.Count,
                        tab.FolderOpen, tab.Artwork, AutoStack = tab.AutoStack ?? (tab.StackByType ? (bool?)true : null)
                    }).ToArray()
                }).ToArray()
            };
        }

        // 只在打开选择器时列出路径。普通状态刷新不扫描桌面，也不返回整个文件列表。
        private GridFileChoice[] Choices(GridHostRequest request)
        {
            if (request.Key == "organize")
            {
                if (request.Value == "categories")
                {
                    var targets = app.Store.State.Tabs().Where(item => item.AcceptsReferences).ToLookup(item => item.Name);
                    var files = app.Isolated ? app.DesktopItems() : ShellDesktop.Files();
                    return app.Candidates(files).GroupBy(item => DesktopCategories.For(item.Id)).SelectMany(category =>
                    {
                        var existing = targets[category.Key].FirstOrDefault();
                        return category.OrderBy(item => item.Name).Select(item => new GridFileChoice
                        {
                            Path = item.Id, Name = item.Name, Group = category.Key,
                            Tab = existing == null ? "@" + category.Key : existing.Id
                        });
                    }).ToArray();
                }
                if (request.Value != null) throw new InvalidOperationException("不支持此归类方式。");
                var planned = app.ProposeDesktopOrganization();
                if (planned == null) throw new InvalidOperationException(app.Status);
                return planned.Select(pair => new GridFileChoice { Path = pair.Key.Id, Name = pair.Key.Name,
                    Tab = pair.Value.Id, Group = pair.Value.Name }).ToArray();
            }
            var tab = FindTab(app.Store.State, request);
            if (!tab.AcceptsReferences) throw new InvalidOperationException("仅普通格子可添加桌面引用。");
            if (request.Key == "release")
                return tab.Items.Select(path => new GridFileChoice { Path = path, Name = Path.GetFileName(path),
                    Tab = tab.Id }).ToArray();
            if (request.Key != "pick") throw new InvalidOperationException("不支持此文件操作。");
            var owners = app.Store.State.Tabs().SelectMany(item => item.Items.Select(path => new { path, item }))
                .ToDictionary(pair => pair.path, pair => pair.item, StringComparer.OrdinalIgnoreCase);
            return app.DesktopItems().Where(item => app.TestPath(item.Id) && References.Displayable(item.Id)).Select(item =>
                {
                    GridTab owner;
                    owners.TryGetValue(item.Id, out owner);
                    return new GridFileChoice { Name = item.Name, Path = item.Id, Tab = owner == null ? null : owner.Id,
                        Group = owner == null ? null : owner.Name };
                }).Where(item => item.Tab != tab.Id).OrderBy(item => item.Name, StringComparer.CurrentCultureIgnoreCase).ToArray();
        }

        private void ApplySelection(GridHostRequest request)
        {
            var rows = request.Selection;
            if (rows == null || rows.Length == 0 || rows.Length > 4096 ||
                rows.Any(row => row == null || !app.TestPath(row.Path)) ||
                rows.Select(row => row.Path).Distinct(StringComparer.OrdinalIgnoreCase).Count() != rows.Length)
                throw new InvalidOperationException("请选择有效的桌面项目。");
            var available = Choices(request).ToDictionary(item => item.Path, StringComparer.OrdinalIgnoreCase);
            bool categories = request.Key == "organize" && request.Value == "categories";
            var targets = app.Store.State.Tabs().Where(tab => tab.AcceptsReferences).Select(tab => tab.Id).ToArray();
            if (rows.Any(row => !available.ContainsKey(row.Path) || (available[row.Path].Tab != row.Tab &&
                (!categories || !targets.Contains(row.Tab)))))
                throw new InvalidOperationException("项目或归类规则已变化，请重新选择。");
            app.Store.Change(state =>
            {
                if (request.Key == "organize")
                {
                    foreach (var group in rows.GroupBy(row => row.Tab))
                    {
                        string target = group.Key;
                        if (categories && target.StartsWith("@", StringComparison.Ordinal))
                        {
                            if (state.Boxes.Count >= GridState.MaximumBoxes) throw new InvalidOperationException("格子数量将超过 64 个，请改用已有格子。");
                            target = NewBox(state, target.Substring(1), false).Active;
                        }
                        state.Attach(target, group.Select(row => row.Path));
                    }
                }
                else if (request.Key == "pick") state.Attach(request.Tab, rows.Select(row => row.Path));
                else state.Release(rows.Select(row => row.Path));
            }, true);
            app.RefreshAfterSettings();
        }

        private Action Handle(GridHostRequest request, GridManager manager)
        {
            if (app.Store.NeedsRecovery && request.Action != "read")
            {
                if (request.Action != "command")
                    throw new InvalidOperationException("请先恢复格子布局。");
                app.RecoverLayout(request.Key, request.Value);
                return null;
            }
            switch (request.Action)
            {
                case "read": return null;
                case "local":
                    app.ChangeOption(request.Key, request.Value);
                    return null;
                case "enabled":
                    bool enabled;
                    if (!bool.TryParse(request.Value, out enabled))
                        throw new InvalidOperationException("格子开关的值无效。");
                    app.SetEnabled(enabled);
                    return null;
                case "setting":
                    GridRendererSession.ApplySettingsRequest(app.Store,
                        new GridRenderRequest { Action = "settings-edit", Setting = request.Key, Value = request.Value },
                        app.Isolated, app.DisplayChoices());
                    app.RefreshAfterSettings();
                    return null;
                case "box":
                    ApplyBox(request);
                    app.RefreshAfterSettings();
                    return null;
                case "stack":
                    ApplyStackRule(request);
                    app.RefreshAfterSettings();
                    return null;
                case "command":
                    if (commandOpen) throw new InvalidOperationException("请先完成已打开的格子操作。");
                    return Command(request, manager);
                default: throw new InvalidOperationException("桌面格子不支持该操作。");
            }
        }

        private void ApplyStackRule(GridHostRequest request)
        {
            app.Store.Change(state =>
            {
                var rules = state.StackRules;
                int current = rules.FindIndex(rule => rule.Id == request.Value);
                if (request.Value != null && current < 0)
                    throw new InvalidOperationException("叠放规则已不存在。");
                if (request.Key == "save" && request.Rule != null && request.Rule.Extensions != null)
                {
                    if (current < 0 && rules.Count >= 64)
                        throw new InvalidOperationException("最多可设置 64 条叠放规则。");
                    var target = current < 0 ? new GridStackRule() : rules[current];
                    target.Name = (request.Rule.Name ?? "").Trim();
                    target.Extensions = request.Rule.Extensions.Select(ext => (ext ?? "").Trim().TrimStart('.').ToLowerInvariant())
                        .Distinct().ToList();
                    if (current < 0) rules.Add(target);
                    return;
                }
                if (current < 0) throw new InvalidOperationException("请先选择叠放规则。");
                if (request.Key == "remove") { rules.RemoveAt(current); return; }
                int next = current + (request.Key == "up" ? -1 : request.Key == "down" ? 1 : 0);
                if (next < 0 || next >= rules.Count || next == current)
                    throw new InvalidOperationException("无法调整叠放规则顺序。");
                var item = rules[current];
                rules.RemoveAt(current);
                rules.Insert(next, item);
            }, true);
        }

        private void ApplyBox(GridHostRequest request)
        {
            switch (request.Key)
            {
                case "activate":
                case "move-tab":
                case "reorder-tab":
                case "rules":
                case "color":
                    app.Store.Change(state =>
                    {
                        var tab = FindTab(state, request);
                        var box = state.Boxes.Single(item => item.Id == request.Box);
                        switch (request.Key)
                        {
                            case "activate": box.Active = tab.Id; break;
                            case "move-tab":
                                if (request.Value == null ? box.Tabs.Count == 1 :
                                    !state.Boxes.Any(other => other.Id != box.Id && other.Id == request.Value &&
                                        other.Tabs.Count < GridState.MaximumTabsPerBox))
                                    throw new InvalidOperationException("目标格子已变更或标签数量已达上限。");
                                state.MoveTab(box.Id, tab.Id, request.Value);
                                break;
                            case "reorder-tab": state.ReorderTab(box.Id, tab.Id, request.Value, null); break;
                            case "rules":
                                if (!tab.AcceptsReferences || (request.Value ?? "").Length > 512)
                                    throw new InvalidOperationException("仅普通格子可设置最多 512 字的归类规则。");
                                tab.Rules = (request.Value ?? "").Trim();
                                break;
                            case "color":
                                if (!Regex.IsMatch(request.Value ?? "", "^#[0-9A-Fa-f]{6}$"))
                                    throw new InvalidOperationException("请选择有效的格子底色。");
                                box.Color = request.Value.ToUpperInvariant();
                                break;
                        }
                    }, true);
                    return;
                case "collapse-mode":
                    app.Store.Change(state =>
                    {
                        var box = state.Boxes.SingleOrDefault(item => item.Id == request.Box);
                        if (box == null) throw new InvalidOperationException("选定的格子已不存在。");
                        box.SetCollapseMode(request.Value);
                    }, true);
                    return;
                case "remove": case "remove-box": case "dissolve":
                case "name": case "list": case "icon-size": case "stack": case "sort": case "folder-open": case "opacity":
                case "position-lock": case "size-lock": case "hidden": case "direction": case "reset-width":
                case "group-navigation": case "group-title": case "group-wheel": case "group-hover": case "bind":
                    GridRendererSession.ApplySetting(app.Store,
                        new GridRenderRequest { Box = request.Box, Tab = request.Tab, Setting = request.Key, Value = request.Value },
                        app.DisplayChoices(), allowHidden: true);
                    return;
                case "title-emoji":
                case "clear-title":
                case "clear-background":
                case "background-fit":
                case "background-dim":
                    app.Store.Change(state =>
                    {
                        var artwork = FindTab(state, request).Artwork;
                        if (request.Key == "background-fit" || request.Key == "background-dim")
                        {
                            string key = request.Key == "background-fit" ? "BackgroundFit" : "BackgroundDim";
                            string preference = key == "BackgroundFit" ? "WidgetBackgroundUnifiedFit" : "WidgetBackgroundDim";
                            if (!artwork.ContainsKey("BackgroundImage") || !GridPreferences.Accepts(preference, request.Value))
                                throw new InvalidOperationException("请先设置背景图片，并选择有效的背景选项。");
                            artwork[key] = request.Value;
                            return;
                        }
                        if (request.Key == "clear-background")
                        {
                            artwork.Remove("BackgroundImage");
                            artwork.Remove("BackgroundFit");
                            artwork.Remove("BackgroundDim");
                            return;
                        }
                        artwork.Remove("TitleIconImage");
                        artwork.Remove("TitleIconEmoji");
                        string emoji = (request.Value ?? "").Trim();
                        if (request.Key == "title-emoji" && emoji.Length != 0)
                        {
                            if (emoji.Length > 24 || emoji.Any(char.IsControl))
                                throw new InvalidOperationException("标题图标请输入一个简短的表情。");
                            artwork["TitleIconEmoji"] = emoji;
                        }
                    }, true);
                    return;
            }
            throw new InvalidOperationException("单格设置值无效。");
        }

        private static GridTab FindTab(GridState state, GridHostRequest request)
        {
            var box = state.Boxes.FirstOrDefault(item => item.Id == request.Box);
            var tab = box == null ? null : box.Tabs.FirstOrDefault(item => item.Id == request.Tab);
            if (tab == null) throw new InvalidOperationException("选定的格子或标签已不存在。");
            return tab;
        }

        private static GridBox NewBox(GridState state, string name, bool search)
        {
            var box = state.Add(name, null);
            box.Current().Search = search;
            box.SetCollapseMode(search ? GridBox.Expanded : GridBox.SystemDefault);
            box.BoundMonitor = state.NewWidgetMonitor == "@cursor" ?
                Native.MonitorId(Screen.FromPoint(Cursor.Position)) : state.NewWidgetMonitor;
            return box;
        }

        private Action Command(GridHostRequest request, GridManager manager)
        {
            switch (request.Key)
            {
                case "search-grid":
                case "new":
                    bool search = request.Key == "search-grid";
                    string name = search ? "搜索" : (request.Value ?? "").Trim();
                    if (name.Length == 0 || name.Length > 64 || name.Any(char.IsControl))
                        throw new InvalidOperationException("请输入 1～64 个字符的格子名称。");
                    app.Store.Change(state =>
                    {
                        if (search && state.Tabs().Any(item => item.Search))
                            throw new InvalidOperationException("已有搜索格子，请在格子管理中查看。");
                        NewBox(state, name, search);
                    }, true);
                    app.RefreshAfterSettings();
                    return null;
                case "map":
                case "search":
                    return () => manager.OpenGridAction(request.Key, null);
                case "pick-local":
                    if (!FindTab(app.Store.State, request).AcceptsReferences)
                        throw new InvalidOperationException("此标签不能添加文件引用。");
                    return () =>
                    {
                        using (var dialog = new OpenFileDialog { Title = "选择本机文件或快捷方式，仅添加原路径引用",
                            Multiselect = true, DereferenceLinks = false, CheckFileExists = true, RestoreDirectory = true })
                        {
                            if (dialog.ShowDialog(manager) != DialogResult.OK) return;
                            AddPickedFiles(request, dialog.FileNames);
                        }
                    };
                case "toggle-visibility":
                    app.ToggleVisibility();
                    return null;
                case "capsule-order":
                    var ids = app.CapsuleGroups(app.DisplayPlan(app.DisplayChoices()))
                        .FirstOrDefault(group => group.Contains(request.Box) && group.Contains(request.Value));
                    int start = ids == null ? -1 : Array.IndexOf(ids, request.Box);
                    int end = ids == null ? -1 : Array.IndexOf(ids, request.Value);
                    if (start < 0 || Math.Abs(end - start) != 1)
                        throw new InvalidOperationException("胶囊位置已改变，请刷新后重试。");
                    ids[start] = request.Value;
                    ids[end] = request.Box;
                    app.Store.Change(state => state.OrderCapsules(ids), true);
                    app.RefreshAfterSettings();
                    return null;
                case "capsule-reset-order":
                    app.Store.Change(state => state.CapsuleOrder.Clear(), true);
                    app.RefreshAfterSettings();
                    return null;
                case "display-arrange":
                case "display-pin":
                    app.ArrangeDisplays(request.Key == "display-pin");
                    return null;
                case "open-folder":
                    var folder = FindTab(app.Store.State, request).Folder;
                    if (folder == null || !app.TestPath(folder) || !Directory.Exists(folder))
                        throw new InvalidOperationException("映射目录不可用。");
                    return () => app.Open(folder);
                case "organize":
                case "pick":
                case "release":
                    ApplySelection(request);
                    return null;
                case "pick-title":
                case "pick-background":
                    FindTab(app.Store.State, request);
                    return () => PickTabImage(manager, request);
                case "display-move-all":
                    if (!app.DisplayChoices().Any(display => display.Id == request.Value))
                        throw new InvalidOperationException("显示器已断开，请重新选择。");
                    app.Store.Change(state =>
                    {
                        foreach (var box in state.Boxes) box.BoundMonitor = request.Value;
                    }, true);
                    app.RefreshAfterSettings();
                    return null;
                case "organization-history":
                case "capsule-overrides-reset":
                case "background-clear-overrides":
                case "backup-export":
                case "backup-import":
                    return () => manager.OpenSettingsAction(request.Key);
                case "everything-pick":
                    if (!app.Isolated) return () => manager.OpenSettingsAction(request.Key);
                    break;
                case "snapshot-save":
                    app.Store.SaveSnapshot(request.Value);
                    return null;
                case "snapshot-restore":
                    app.Store.RestoreSnapshot(request.Value);
                    app.RefreshAfterSettings();
                    return null;
                case "restore-timed":
                    app.Store.RestoreTimed(request.Value);
                    app.RefreshAfterSettings();
                    return null;
                case "undo":
                    if (!app.Store.Undo()) throw new InvalidOperationException("没有可撤销的布局修改。");
                    app.RefreshAfterSettings();
                    return null;
                case "background-pick": return () => PickBackground(manager);
            }
            throw new InvalidOperationException("桌面格子不支持该命令。");
        }

        // 路径只来自格子进程自己的系统选择器。网页请求不能提交任意磁盘文件。
        internal void AddPickedFiles(GridHostRequest request, string[] paths)
        {
            var tab = FindTab(app.Store.State, request);
            if (!tab.AcceptsReferences || paths == null || paths.Length == 0 || paths.Length > 4096 ||
                paths.Any(path => !app.TestPath(path) || !File.Exists(path)))
                throw new InvalidOperationException("文件或格子已变化，请重新选择本机文件。");
            if (paths.Any(path => !References.Displayable(path))) throw new InvalidOperationException(References.Unavailable);
            var added = paths.Except(tab.Items, StringComparer.OrdinalIgnoreCase).ToArray();
            if (added.Length == 0) { app.Report("所选文件已在此格子中"); return; }
            app.Store.Change(state => state.Attach(tab.Id, added), true);
            app.RefreshAfterSettings();
            app.Report("已添加 " + added.Length + " 项引用，文件仍在原处");
        }

        private void PickTabImage(GridManager manager, GridHostRequest request)
        {
            bool title = request.Key == "pick-title";
            string id = FindTab(app.Store.State, request).Id;
            PickImage(manager, id, title ? "title-icon" : "background", name =>
                app.Store.Change(state =>
                {
                    var artwork = FindTab(state, request).Artwork;
                    if (title)
                    {
                        artwork.Remove("TitleIconEmoji");
                        artwork["TitleIconImage"] = name;
                    }
                    else
                    {
                        artwork.Remove("BackgroundColor");
                        artwork["BackgroundImage"] = name;
                    }
                }, true));
        }

        private void PickBackground(GridManager manager)
        {
            string mode;
            if (!app.Store.State.Preferences.TryGetValue("WidgetBackgroundMode", out mode) || mode == "Material")
                throw new InvalidOperationException("请先选择统一背景或全景背景。");
            bool panorama = mode == "Panorama";
            string key = panorama ? "WidgetBackgroundPanoramaImage" : "WidgetBackgroundUnifiedImage";
            PickImage(manager, "shared", panorama ? "panorama" : "background",
                name => app.Store.Change(state => GridPreferences.Set(state, key, name)));
        }

        private void PickImage(GridManager manager, string assetDirectory, string stem, Action<string> save)
        {
            using (var picker = new OpenFileDialog { Filter = "图片|*.png;*.jpg;*.jpeg;*.bmp;*.ico;*.svg" })
            {
                if (picker.ShowDialog(manager) != DialogResult.OK) return;
                var image = new FileInfo(picker.FileName);
                if (!image.Exists || image.Length > 10 * 1024 * 1024)
                    throw new InvalidOperationException("无法读取图片，或图片超过 10 MiB。");
                string extension = image.Extension.ToLowerInvariant();
                if (!(new[] { ".png", ".jpg", ".jpeg", ".bmp", ".ico", ".svg" }).Contains(extension))
                    throw new InvalidOperationException("不支持此图片格式。");
                string name = stem + extension;
                string directory = Path.Combine(root, "artwork", "widget-assets", assetDirectory);
                Directory.CreateDirectory(directory);
                string target = Path.Combine(directory, name);
                string pending = target + "." + GridState.NewId() + ".tmp";
                string rollback = pending + ".bak";
                bool saved = false;
                try
                {
                    image.CopyTo(pending);
                    if (new FileInfo(pending).Length > 10 * 1024 * 1024)
                        throw new InvalidOperationException("背景或标题图片超过 10 MiB。");
                    File.SetLastWriteTimeUtc(pending, DateTime.UtcNow);
                    if (File.Exists(target)) File.Replace(pending, target, rollback);
                    else File.Move(pending, target);
                    try
                    {
                        save(name);
                        saved = true;
                    }
                    catch
                    {
                        if (File.Exists(rollback)) File.Replace(rollback, target, null);
                        else File.Delete(target);
                        throw;
                    }
                    app.RefreshAfterSettings();
                }
                finally
                {
                    if (File.Exists(pending)) File.Delete(pending);
                    if (saved && File.Exists(rollback)) File.Delete(rollback);
                }
            }
        }
    }
}
