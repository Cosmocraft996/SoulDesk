using System;
using System.IO;
using System.Linq;
using System.Windows.Forms;

namespace SoulDesk.DesktopGrid
{
    public sealed class GridHostRequest
    {
        public string Id, Action, Key, Value, Box, Tab;
    }

    // 主设置窗口和格子菜单共用格子进程的布局存储，并在同一消息线程上提交修改。
    internal sealed class GridHostSettings
    {
        private readonly GridApplication app;
        private readonly string root, requestPath, replyPath;
        private bool commandOpen;

        internal GridHostSettings(GridApplication app, string root, string directory)
        {
            this.app = app;
            this.root = root;
            requestPath = Path.Combine(directory, "request.json");
            replyPath = Path.Combine(directory, "reply.json");
        }

        internal void HandleRequest(GridManager manager)
        {
            if (!File.Exists(requestPath))
                return;
            var request = LocalJson.TryRead<GridHostRequest>(requestPath);
            File.Delete(requestPath);
            Guid id;
            if (request == null || !Guid.TryParseExact(request.Id, "N", out id))
                return;

            try
            {
                if (request.Action == "status")
                {
                    LocalJson.Write(replyPath, new { request.Id, State = new { app.Phase } });
                    return;
                }
                var action = Handle(request, manager);
                LocalJson.Write(replyPath, new { request.Id, State = Snapshot(), Error = (string)null });
                if (action != null)
                {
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
            }
            catch (IOException error) { ReplyError(request, error); }
            catch (InvalidDataException error) { ReplyError(request, error); }
            catch (UnauthorizedAccessException error) { ReplyError(request, error); }
            catch (InvalidOperationException error) { ReplyError(request, error); }
        }

        private void ReplyError(GridHostRequest request, Exception error)
        {
            LocalJson.Write(replyPath, new { request.Id, Error = error.Message });
        }

        private object Snapshot()
        {
            var state = app.Store.State;
            return new
            {
                app.Active, app.CanEnable, app.Status, app.Hotkey, app.Isolated,
                CanUndo = app.Store.CanUndo, SnapshotTime = app.Store.SnapshotTime,
                app.Store.NeedsRecovery, app.Store.RecoveryBlocked, app.Store.RecoveryBackupTime, app.Store.RecoverySnapshotTime,
                state.AutoSort, state.IncludePublic, state.SearchIndexed, state.EverythingCli,
                state.DefaultCollapseMode, state.CapsuleBar, state.CapsuleSpacing, state.CoordinatedMove,
                state.NewWidgetMonitor, state.Preferences, StackRuleCount = state.StackRules.Count,
                PreferenceRows = GridPreferences.Rows.Where(row => row.Row != null).ToArray(),
                Displays = app.DisplayChoices(),
                Boxes = state.Boxes.Select(box => new
                {
                    box.Id, Name = box.Current().Name, box.Active, box.Hidden, box.DisplayMode,
                    OpacityOverride = box.OpacityOverride,
                    box.BoundMonitor, box.LocksPosition, box.LocksSize, box.ExpansionDirection, box.CapsuleWidth,
                    box.GroupNavigation, box.GroupTitleDisplay, box.GroupWheel, GroupHover = box.GroupHoverOverride ??
                        (box.GroupHover ? (bool?)true : null),
                    Tabs = box.Tabs.Select(tab => new
                    {
                        tab.Id, tab.Name, Mapped = tab.Folder != null, tab.List, tab.IconSize, tab.Sort,
                        tab.FolderOpen, tab.Artwork, AutoStack = tab.AutoStack ?? (tab.StackByType ? (bool?)true : null)
                    }).ToArray()
                }).ToArray()
            };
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
                case "enabled":
                    bool enabled;
                    if (!bool.TryParse(request.Value, out enabled))
                        throw new InvalidOperationException("格子开关的值无效。");
                    if (enabled && !app.CanEnable)
                        throw new InvalidOperationException("当前安装包缺少桌面格子运行文件。");
                    if (app.Active != enabled) app.Toggle();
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
                case "command":
                    if (commandOpen) throw new InvalidOperationException("请先完成已打开的格子操作。");
                    return Command(request, manager);
                default: throw new InvalidOperationException("桌面格子不支持该操作。");
            }
        }

        private void ApplyBox(GridHostRequest request)
        {
            switch (request.Key)
            {
                case "collapse-mode":
                    app.Store.Change(state =>
                    {
                        var box = state.Boxes.SingleOrDefault(item => item.Id == request.Box);
                        if (box == null) throw new InvalidOperationException("选定的格子已不存在。");
                        box.SetCollapseMode(request.Value);
                    }, true);
                    return;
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

        private Action Command(GridHostRequest request, GridManager manager)
        {
            switch (request.Key)
            {
                case "manager":
                case "new":
                case "map":
                case "search":
                case "preview-organize":
                case "preview-move":
                    return () => manager.OpenGridAction(request.Key, null);
                case "appearance":
                case "rules":
                case "pick":
                    FindTab(app.Store.State, request);
                    return () => manager.OpenGridAction(request.Key, request.Tab);
                case "pick-title":
                case "pick-background":
                    FindTab(app.Store.State, request);
                    return () => PickTabImage(manager, request);
                case "stack-rules":
                case "organization-history":
                case "capsule-overrides-reset":
                case "display-move-all":
                case "background-clear-overrides":
                case "backup-export":
                case "backup-import":
                    return () => manager.OpenSettingsAction(request.Key);
                case "everything-pick":
                    if (!app.Isolated) return () => manager.OpenSettingsAction(request.Key);
                    break;
                case "storage": return app.OpenOrganizationDirectory;
                case "snapshot-save":
                    app.Store.SaveSnapshot(request.Value);
                    return null;
                case "snapshot-restore":
                    app.Store.RestoreSnapshot(request.Value);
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
