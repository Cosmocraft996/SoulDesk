using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;

namespace SoulDesk.DesktopGrid
{
    public sealed class GridRenderBox
    {
        public GridBox Box;
        public int X, Y, Width, Height, LogicalWidth, LogicalHeight;
        internal GridDisplayInfo Display;
        internal bool Offline;

        // 只裁剪送到窗口的成员。原布局、拖入许可和格内顺序不随桌面交接改变。
        internal GridRenderBox ForDisplay(HashSet<string> allowed, HashSet<string> pending)
        {
            Func<string, bool> omit = path => !allowed.Contains(path) || (pending != null && pending.Contains(path));
            if (!Box.Tabs.Any(tab => tab.Items.Any(omit))) return this;
            var copy = (GridRenderBox)MemberwiseClone();
            copy.Box = LocalJson.Copy(Box);
            foreach (var tab in copy.Box.Tabs) tab.Items.RemoveAll(path => omit(path));
            return copy;
        }

        internal static GridRenderBox At(GridBox box, Rectangle bounds, Size? logicalSize = null)
        {
            return new GridRenderBox
            {
                Box = box, X = bounds.X, Y = bounds.Y, Width = bounds.Width, Height = bounds.Height,
                LogicalWidth = (logicalSize ?? bounds.Size).Width, LogicalHeight = (logicalSize ?? bounds.Size).Height
            };
        }
    }

    public sealed class GridRenderState
    {
        // 版本 2 的 Files 仅包含 Boxes 以外的可用路径。旧界面遇到新协议须在接管桌面前退出。
        public int Version = 2;
        public int MaximumTabs = GridState.MaximumTabsPerBox;
        public int OwnerPid;
        public string OwnerStarted;
        public string Session;
        public long Revision;
        public bool Visible, Closing;
        public bool SettingsOnly, Isolated, AutoSort, IncludePublic, SearchIndexed = true;
        public string EverythingCli;
        public long SettingsFocus;
        public string SettingsPage;
        public string NewWidgetMonitor;
        public Dictionary<string, string> Preferences = new Dictionary<string, string>(StringComparer.Ordinal);
        public GridPreference[] PreferenceRows = GridPreferences.Rows;
        public string DefaultCollapseMode = GridBox.Smart;
        public GridDisplayInfo[] Displays = new GridDisplayInfo[0];
        public string CapsuleBar;
        public string[] CapsuleOrder = new string[0];
        public int CapsuleSpacing = 8;
        public bool CoordinatedMove = true;
        public GridStackRule[] StackRules = new GridStackRule[0];
        public WindowIdentity DesktopLayer;
        public string DesktopStarted;
        public GridRenderBox[] Boxes = new GridRenderBox[0];
        public string[] Files = new string[0];
        public string Completed;
        public string LastAction;
        public string[] Accepted = new string[0];
        public bool DesktopDropPending;
        public string DesktopFilterError;
        public string Error;
    }

    public sealed class GridDisplayInfo
    {
        public string Id, Name;
        public bool Primary;
        public int X, Y, Width, Height, Scale = 100;
        internal Rectangle Work;
        internal System.Windows.Forms.Screen Screen;

        internal int Pixels(int units) { return (int)Math.Round(units * Scale / 100.0); }
        internal int Logical(int pixels) { return (int)Math.Round(pixels * 100.0 / Scale); }
    }

    public sealed class GridRendererPulse
    {
        public string Session;
        public int Pid;
        public long Counter, Revision;
        public bool Refreshing;
        public long[] Windows;
    }

    public sealed class GridRenderRequest
    {
        public int Version;
        public string Session;
        public long Revision;
        public string Id;
        public string Action;
        public string Box;
        public string Tab;
        public string Before;
        public string Target;
        public string[] ExpectedTabs;
        public string[] CapsuleOrder;
        public string[] Paths;
        public string[] DisplayOrder;
        public bool? Collapsed;
        public string CollapseMode;
        public string Setting;
        public string Value;
        public double? CapsuleWidth;
        public Dictionary<string, string> Metadata;
        public GridMoveRequest[] Moves;
        public GridRenderBounds Bounds;
    }

    public sealed class GridRenderBounds
    {
        public int X, Y, Width, Height;
    }

    public sealed class GridMoveRequest
    {
        public string Box;
        public GridRenderBounds Bounds;
    }

    internal sealed class GridRendererSession : IDisposable
    {
        private readonly string directory;
        private readonly string stateFile;
        private readonly string requestFile;
        private readonly GridRenderState state = new GridRenderState();
        private readonly Func<IEnumerable<string>> readDesktopFiles;
        private readonly HashSet<string> desktopFolders;
        private GridRenderBox[] layoutBoxes;
        private HashSet<string> allowedFiles;
        private HashSet<string> desktopReferences;
        private long layoutRevision;
        private Process renderer;
        private string publishedSettingsReply;
        private bool published;
        private byte[] pendingState;
        private readonly Stopwatch publishFailure = new Stopwatch();

        internal GridRendererSession(string root, WindowIdentity desktopLayer = null, bool settingsOnly = false,
            Func<IEnumerable<string>> readDesktopFiles = null)
        {
            this.readDesktopFiles = readDesktopFiles;
            using (var process = Process.GetCurrentProcess())
            {
                state.OwnerPid = process.Id;
                state.OwnerStarted = process.StartTime.ToUniversalTime().Ticks.ToString(
                    System.Globalization.CultureInfo.InvariantCulture);
            }
            state.Session = GridState.NewId();
            state.SettingsOnly = settingsOnly;
            state.DesktopLayer = desktopLayer;
            if (desktopLayer != null)
            {
                state.DesktopStarted = desktopLayer.Started.ToString(System.Globalization.CultureInfo.InvariantCulture);
                desktopFolders = new HashSet<string>(ShellDesktop.Folders(), StringComparer.OrdinalIgnoreCase);
            }
            directory = Path.Combine(root, "deskbox-renderer-" + state.Session);
            Directory.CreateDirectory(directory);
            stateFile = Path.Combine(directory, "state.json");
            requestFile = Path.Combine(directory, "request.json");
        }

        internal void Start(string executable)
        {
            if (renderer != null)
                throw new InvalidOperationException("格子界面已经启动。");
            string mode = state.SettingsOnly ? "--souldesk-grid-settings" :
                state.DesktopLayer == null ? "--souldesk-grid-renderer" : "--souldesk-grid-desktop";
            renderer = Process.Start(new ProcessStartInfo(executable, mode + " \"" + directory + "\"")
                {
                    UseShellExecute = false,
                    WorkingDirectory = Path.GetDirectoryName(executable),
                    CreateNoWindow = true
                });
        }

        internal bool Exited { get { return renderer != null && renderer.HasExited; } }
        internal bool PublishTimedOut { get { return publishFailure.ElapsedMilliseconds >= 3500; } }
        internal bool AcceptedDrop { get { return state.LastAction == "group" && state.Accepted.Length > 0; } }
        internal string Error
        {
            get
            {
                string path = Path.Combine(directory, "preview-error.txt");
                try { return File.Exists(path) ? File.ReadAllText(path).Split('\n')[0].Trim() : null; }
                catch (IOException) { return null; }
                catch (UnauthorizedAccessException) { return null; }
            }
        }

        internal bool Ready()
        {
            if (renderer == null || renderer.HasExited || state.DesktopLayer == null)
                return false;
            var pulse = LocalJson.TryRead<GridRendererPulse>(Path.Combine(directory, "pulse.json"));
            return pulse != null && !pulse.Refreshing && pulse.Session == state.Session && pulse.Pid == renderer.Id &&
                pulse.Revision == state.Revision && pulse.Windows != null && pulse.Windows.Length == state.Boxes.Length &&
                pulse.Windows.Distinct().Count() == pulse.Windows.Length &&
                pulse.Windows.All(handle =>
                {
                    var window = new IntPtr(handle);
                    var identity = WindowIdentity.Read(window);
                    return identity != null && identity.Pid == renderer.Id &&
                        Native.GetWindow(window, 4) == state.DesktopLayer.Hwnd;
                });
        }

        internal void AddToLease(GridLease lease)
        {
            lease.Renderer = new WindowIdentity
            {
                Pid = renderer.Id, Session = renderer.SessionId, Started = renderer.StartTime.ToUniversalTime().Ticks
            };
            lease.RendererSession = state.Session;
            lease.RendererImage = renderer.MainModule.FileName;
        }

        internal void SetVisible(bool visible = true)
        {
            if (state.Visible == visible)
                return;
            state.Visible = visible;
            state.Revision++;
            try { WriteState(); }
            catch { state.Visible = !visible; state.Revision--; throw; }
            layoutRevision = state.Revision;
        }

        internal void PublishSettings(GridState preferences, bool isolated, bool focus = false, string page = null,
            GridDisplayInfo[] displays = null)
        {
            string everything = isolated ? null : preferences.EverythingCli;
            displays = displays ?? new GridDisplayInfo[0];
            if (!focus && state.Visible && state.Isolated == isolated && state.AutoSort == preferences.AutoSort &&
                state.IncludePublic == preferences.IncludePublic && state.SearchIndexed == preferences.SearchIndexed &&
                state.EverythingCli == everything && state.DefaultCollapseMode == preferences.DefaultCollapseMode &&
                state.CapsuleBar == preferences.CapsuleBar && state.CapsuleSpacing == preferences.CapsuleSpacing &&
                state.CoordinatedMove == preferences.CoordinatedMove && publishedSettingsReply == state.Completed &&
                state.NewWidgetMonitor == preferences.NewWidgetMonitor && state.Displays.Length == displays.Length &&
                state.Displays.Zip(displays, (left, right) => left.Id == right.Id && left.Name == right.Name &&
                    left.Primary == right.Primary).All(same => same) &&
                state.Preferences.Count == preferences.Preferences.Count &&
                state.Preferences.All(entry => preferences.Preferences.ContainsKey(entry.Key) &&
                    preferences.Preferences[entry.Key] == entry.Value))
                return;
            state.Isolated = isolated;
            state.AutoSort = preferences.AutoSort;
            state.IncludePublic = preferences.IncludePublic;
            state.SearchIndexed = preferences.SearchIndexed;
            state.NewWidgetMonitor = preferences.NewWidgetMonitor;
            state.EverythingCli = everything;
            if (focus)
            {
                state.SettingsFocus++;
                state.SettingsPage = page;
            }
            Publish(new GridRenderBox[0], new string[0], true, preferences.DefaultCollapseMode,
                displays, preferences.CapsuleBar, preferences.CapsuleSpacing, preferences.CoordinatedMove,
                preferences: preferences.Preferences);
            publishedSettingsReply = state.Completed;
        }

        internal void Publish(IEnumerable<GridRenderBox> boxes, IEnumerable<string> files, bool visible,
            string defaultCollapseMode = GridBox.Smart, GridDisplayInfo[] displays = null,
            string capsuleBar = null, int capsuleSpacing = 8, bool coordinatedMove = true, GridStackRule[] stackRules = null,
            Dictionary<string, string> preferences = null, string[] capsuleOrder = null,
            HashSet<string> desktopItems = null, HashSet<string> confirmed = null)
        {
            layoutBoxes = boxes.ToArray();
            state.Visible = visible;
            state.DefaultCollapseMode = defaultCollapseMode;
            state.Displays = displays ?? new GridDisplayInfo[0];
            state.CapsuleBar = capsuleBar;
            state.CapsuleOrder = capsuleOrder ?? new string[0];
            state.CapsuleSpacing = capsuleSpacing;
            state.CoordinatedMove = coordinatedMove;
            state.StackRules = stackRules ?? new GridStackRule[0];
            state.Preferences = preferences ?? new Dictionary<string, string>();
            PublishDesktopFiles(files, desktopItems, confirmed);
            layoutRevision = state.Revision;
        }

        // 目录通知可以先于拖放请求送达。用最新路径校验请求，保留原来指向的格子和标签。
        internal void PublishDesktopFiles(IEnumerable<string> files, HashSet<string> desktopItems, HashSet<string> confirmed)
        {
            desktopReferences = desktopItems;
            allowedFiles = new HashSet<string>(files.Where(References.IsLocalPath), StringComparer.OrdinalIgnoreCase);
            PublishDesktopVisibility(confirmed);
        }

        // Windows 的筛选确认只改变可见成员，不改变文件许可，也不作废正在途中的拖放。
        internal void PublishDesktopVisibility(HashSet<string> confirmed, string filterError = null)
        {
            HashSet<string> pending = null;
            state.DesktopDropPending = false;
            state.DesktopFilterError = filterError;
            if (desktopReferences != null && desktopReferences.Count > 0)
            {
                pending = new HashSet<string>(desktopReferences, StringComparer.OrdinalIgnoreCase);
                if (confirmed != null) pending.ExceptWith(confirmed);
                state.DesktopDropPending = AcceptedDrop && pending.Overlaps(state.Accepted);
            }
            // 先按完整许可和桌面交接结果裁剪。已显示的成员不再逐条重复写入文件清单。
            state.Boxes = layoutBoxes.Select(box => box.ForDisplay(allowedFiles, pending)).ToArray();
            // 正式界面可按桌面父目录提交候选，最终权限由控制器复核。无需把格外桌面清单写入快照。
            var extras = allowedFiles.Except(state.Boxes.SelectMany(box => box.Box.Tabs).SelectMany(tab => tab.Items),
                StringComparer.OrdinalIgnoreCase);
            if (desktopFolders != null) extras = extras.Where(path => !desktopFolders.Contains(Path.GetDirectoryName(path)));
            state.Files = extras.ToArray();
            state.Revision++;
            WriteState();
        }

        private void WriteState()
        {
            pendingState = LocalJson.Encode(state);
            SendState();
        }

        private void SendState()
        {
            // 首帧必须成功才能启动界面。启动后只重发最新状态，不再次执行已保存的操作。
            try
            {
                LocalJson.WriteBytes(stateFile, pendingState);
                published = true;
                pendingState = null;
                publishFailure.Reset();
                return;
            }
            catch (IOException) { if (!published) throw; }
            catch (UnauthorizedAccessException) { if (!published) throw; }
            publishFailure.Start();
        }

        internal bool ApplyRequest(GridStore store, string topology = null,
            Func<GridBox, Rectangle, GridPosition> locate = null, Action<string, string> show = null)
        {
            if (pendingState != null)
            {
                SendState();
                if (pendingState != null) return false;
            }
            // 连续替换可能具有相同的写入时间。操作请求只按会话和唯一编号去重。
            if (!File.Exists(requestFile)) return false;
            var request = LocalJson.TryRead<GridRenderRequest>(requestFile, consume: true);
            Guid requestId;
            if (request == null || request.Version != state.Version || request.Session != state.Session ||
                !Guid.TryParseExact(request.Id, "N", out requestId) || request.Id == state.Completed)
                return false;

            state.Completed = request.Id;
            state.LastAction = request.Action != null && request.Action.Length < 32 ? request.Action : null;
            state.Accepted = new string[0];
            state.DesktopDropPending = false;
            state.Error = null;
            try
            {
                if (Apply(store, request, topology, locate, show))
                    return true;
            }
            catch (IOException error) { state.Error = error.Message; }
            catch (InvalidDataException error) { state.Error = error.Message; }
            catch (UnauthorizedAccessException error) { state.Error = error.Message; }
            catch (InvalidOperationException error) { state.Error = error.Message; }
            WriteState();
            return false;
        }

        private bool Apply(GridStore store, GridRenderRequest request, string topology,
            Func<GridBox, Rectangle, GridPosition> locate, Action<string, string> show)
        {
            bool membership = request.Action == "group" || request.Action == "transfer" || request.Action == "release";
            long oldestRevision = membership ? layoutRevision : state.Revision;
            if (!state.Visible || request.Revision < oldestRevision || request.Revision > state.Revision)
                throw new InvalidOperationException("格子已更新，请重新操作。");
            if (state.SettingsOnly)
                return ApplySettingsRequest(store, request, state.Isolated, state.Displays, show);
            if (request.Action == "capsule-order")
            {
                if (request.CapsuleOrder == null || !request.CapsuleOrder.Contains(request.Box))
                    throw new InvalidOperationException("胶囊排列缺少拖动来源。");
                store.Change(next => next.OrderCapsules(request.CapsuleOrder), true);
                return true;
            }
            if (request.Action == "activate" || request.Action == "collapse" || request.Action == "detach" ||
                request.Action == "merge" || request.Action == "reorder" || request.Action == "collapse-mode")
                return ApplyBox(store, request);
            if (request.Action == "position" || request.Action == "resize")
                return ApplyPosition(store, request, topology, locate);
            if (request.Action == "move-many")
                return ApplyMoveMany(store, request.Moves, topology, locate);
            if (request.Action == "edit")
                return ApplySetting(store, request, state.Displays);
            if (request.Action == "show" && show != null)
            {
                bool known = request.Setting == "manager" || request.Setting == "search" ||
                    request.Setting == "new" || request.Setting == "map" ||
                    request.Setting == "rules" || request.Setting == "pick" || request.Setting == "appearance" ||
                    request.Setting == "organization" || request.Setting == "stack-rules" || request.Setting == "settings" ||
                    request.Setting == "file-settings" || request.Setting == "search-settings" || request.Setting == "layout";
                if (!known || !state.Boxes.Any(box => box.Box.Id == request.Box &&
                    box.Box.Tabs.Any(tab => tab.Id == request.Tab)))
                    throw new InvalidOperationException("格子菜单入口已失效。");
                show(request.Setting, request.Tab);
                return false;
            }
            state.Accepted = ApplyMembers(store, request);
            return state.Accepted.Length > 0;
        }

        internal static bool ApplySettingsRequest(GridStore store, GridRenderRequest request, bool isolated,
            GridDisplayInfo[] displays, Action<string, string> show = null)
        {
            if (request.Action == "settings-show" && show != null &&
                (request.Setting == "manager" || request.Setting == "organization" || request.Setting == "stack-rules" ||
                 request.Setting == "organization-history" || request.Setting == "organization-rule" ||
                 request.Setting == "capsule-overrides-reset" || request.Setting == "display-move-all" ||
                 request.Setting == "background-clear-overrides" ||
                 request.Setting == "backup-export" || request.Setting == "backup-import" ||
                 request.Setting == "everything-pick" && !isolated))
            {
                show(request.Setting, null);
                return false;
            }
            if (request.Action != "settings-edit")
                throw new InvalidOperationException("设置入口不支持该操作。");
            store.Change(preferences =>
            {
                if (GridPreferences.Known(request.Setting))
                {
                    GridPreferences.Set(preferences, request.Setting, request.Value);
                    return;
                }
                if (request.Setting == "new-widget-monitor" && (request.Value == null || request.Value == "@primary" ||
                    request.Value == "@cursor" || displays.Any(display => display.Id == request.Value)))
                {
                    preferences.NewWidgetMonitor = request.Value;
                    return;
                }
                bool flag;
                if (bool.TryParse(request.Value, out flag))
                {
                    switch (request.Setting)
                    {
                        case "auto-sort": preferences.AutoSort = flag; return;
                        case "include-public": preferences.IncludePublic = flag; return;
                        case "coordinated-move": preferences.CoordinatedMove = flag; return;
                        case "search-index":
                            if (!isolated) { preferences.SearchIndexed = flag; return; }
                            break;
                    }
                }
                if (request.Setting == "default-collapse" && request.Value != GridBox.SystemDefault &&
                    GridBox.CollapseModes.Contains(request.Value))
                {
                    preferences.SetDefaultCollapseMode(request.Value);
                    return;
                }
                if (request.Setting == "capsule-bar" && (request.Value == null || request.Value == "Horizontal" ||
                    request.Value == "Vertical"))
                {
                    preferences.CapsuleBar = request.Value;
                    return;
                }
                int spacing;
                if (request.Setting == "capsule-spacing" && int.TryParse(request.Value, out spacing) &&
                    spacing >= 0 && spacing <= 32)
                {
                    preferences.CapsuleSpacing = spacing;
                    return;
                }
                if (request.Setting == "everything-clear" && !isolated)
                {
                    preferences.EverythingCli = null;
                    return;
                }
                throw new InvalidOperationException("不支持此设置或设置值无效。");
            });
            return true;
        }

        private string PrimaryMonitor()
        {
            return state.Displays.Where(display => display.Primary).Select(display => display.Id).FirstOrDefault();
        }

        private bool ApplyPosition(GridStore store, GridRenderRequest request, string topology,
            Func<GridBox, Rectangle, GridPosition> locate)
        {
            var box = store.State.Boxes.SingleOrDefault(item => item.Id == request.Box);
            var bounds = request.Bounds;
            if (box == null || (request.Action == "resize" ? box.LocksSize : box.LocksPosition) ||
                !ValidBounds(bounds) || topology == null || locate == null || !GridBox.IsCapsuleWidth(request.CapsuleWidth))
                throw new InvalidOperationException("格子已锁定或位置无效。");
            var position = locate(box, new Rectangle(bounds.X, bounds.Y, bounds.Width, bounds.Height));
            store.Change(next =>
            {
                next.Place(topology, box.Id, position, PrimaryMonitor());
                if (request.Action == "resize" && request.CapsuleWidth.HasValue)
                    next.Boxes.Single(item => item.Id == box.Id).CapsuleWidth = request.CapsuleWidth;
            });
            return true;
        }

        private static bool ValidBounds(GridRenderBounds bounds)
        {
            return bounds != null && bounds.Width > 0 && bounds.Height > 0 && bounds.Width <= 32000 && bounds.Height <= 32000 &&
                bounds.X >= -1000000 && bounds.Y >= -1000000 && bounds.X <= 1000000 && bounds.Y <= 1000000;
        }

        internal static bool ApplySetting(GridStore store, GridRenderRequest request, GridDisplayInfo[] displays,
            bool allowHidden = false)
        {
            var box = store.State.Boxes.SingleOrDefault(item => item.Id == request.Box && (allowHidden || !item.Hidden));
            if (box == null || !box.Tabs.Any(tab => tab.Id == request.Tab))
                throw new InvalidOperationException("格子或标签已不存在。");
            store.Change(next =>
            {
                var current = next.Boxes.Single(item => item.Id == request.Box);
                var tab = current.Tabs.Single(item => item.Id == request.Tab);
                if (tab.Search && (request.Setting == "list" || request.Setting == "sort" || request.Setting == "icon-size" ||
                    request.Setting == "stack" || request.Setting == "stack-settings" || request.Setting == "folder-open"))
                    throw new InvalidOperationException("搜索格子不支持文件设置。");
                switch (request.Setting)
                {
                    case "name":
                        string name = (request.Value ?? "").Trim();
                        if (name.Length == 0 || name.Length > 64)
                            throw new InvalidOperationException("格子名称必须为 1～64 个字符。");
                        tab.Name = name;
                        break;
                    case "list": tab.List = ReadSwitch(request.Value); break;
                    case "opacity":
                        int opacity = 90;
                        if (request.Value != null && (!int.TryParse(request.Value,
                            System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture,
                            out opacity) || opacity < 35 || opacity > 100))
                            throw new InvalidOperationException("单格不透明度必须为 35～100 的整数。");
                        current.Opacity = opacity;
                        current.UseCustomOpacity = request.Value != null;
                        break;
                    case "icon-size":
                        double size;
                        if (request.Value == null)
                            tab.IconSize = null;
                        else if (double.TryParse(request.Value, System.Globalization.NumberStyles.AllowDecimalPoint,
                            System.Globalization.CultureInfo.InvariantCulture, out size) && size >= 24 && size <= 56)
                            tab.IconSize = size;
                        else throw new InvalidOperationException("图标大小必须在 24～56 之间。");
                        break;
                    case "stack":
                        tab.AutoStack = request.Value == null ? (bool?)null : ReadSwitch(request.Value);
                        tab.StackByType = tab.AutoStack ?? false;
                        break;
                    case "sort": tab.ChangeSort(request.Value); break;
                    case "folder-open":
                        if (request.Value != null && request.Value != "Explorer" && request.Value != "Embedded")
                            throw new InvalidOperationException("文件夹打开方式无效。");
                        tab.FolderOpen = request.Value;
                        break;
                    case "position-lock": current.PositionLocked = ReadSwitch(request.Value); break;
                    case "size-lock": current.SizeLocked = ReadSwitch(request.Value); break;
                    case "hidden": current.Hidden = ReadSwitch(request.Value); break;
                    case "direction":
                        if (!GridBox.IsExpansionDirection(request.Value))
                            throw new InvalidOperationException("胶囊展开方向无效。");
                        current.ExpansionDirection = request.Value;
                        break;
                    case "remove":
                    case "remove-box":
                    case "dissolve":
                        if ((request.Setting != "remove" || request.Value != null) &&
                            request.Value != string.Join(",", current.Tabs.Select(member => member.Id)))
                            throw new InvalidOperationException("格子标签已变更，请重新确认。");
                        if (request.Setting == "remove") next.RemoveTab(current.Id, tab.Id);
                        else if (request.Setting == "dissolve") next.Dissolve(current);
                        else next.RemoveBox(current.Id);
                        break;
                    case "reset-width": current.CapsuleWidth = null; break;
                    case "group-navigation": current.GroupNavigation = request.Value; break;
                    case "group-title": current.GroupTitleDisplay = request.Value; break;
                    case "group-wheel": current.GroupWheel = request.Value == null ? (bool?)null : ReadSwitch(request.Value); break;
                    case "group-hover":
                        current.GroupHoverOverride = request.Value == null ? (bool?)null : ReadSwitch(request.Value);
                        current.GroupHover = current.GroupHoverOverride ?? false;
                        break;
                    case "reset-group-switching":
                        current.GroupWheel = null;
                        current.GroupHoverOverride = null;
                        current.GroupHover = false;
                        break;
                    case "bind":
                        if (request.Value != null && request.Value != "@primary" &&
                            !displays.Any(display => display.Id == request.Value))
                            throw new InvalidOperationException("指定的显示器已断开。");
                        current.BoundMonitor = request.Value;
                        break;
                    case "stack-settings":
                        tab.StackSettings = request.Metadata ?? new Dictionary<string, string>();
                        break;
                    case "artwork":
                        tab.Artwork = request.Metadata ?? new Dictionary<string, string>();
                        break;
                    default: throw new InvalidOperationException("格子设置无效。");
                }
            }, true);
            return true;
        }

        private static bool ReadSwitch(string value)
        {
            bool enabled;
            if (!bool.TryParse(value, out enabled))
                throw new InvalidOperationException("格子开关值无效。");
            return enabled;
        }

        private bool ApplyMoveMany(GridStore store, GridMoveRequest[] moves, string topology,
            Func<GridBox, Rectangle, GridPosition> locate)
        {
            if (!store.State.CoordinatedMove || moves == null || moves.Length < 2 || moves.Length > 64 ||
                locate == null || topology == null)
                throw new InvalidOperationException("联动移动已停用，或提交的格子集合无效。");
            var positions = new Dictionary<string, GridPosition>(StringComparer.Ordinal);
            foreach (var move in moves)
            {
                var box = move == null ? null : store.State.Boxes.SingleOrDefault(item => item.Id == move.Box);
                var bounds = move == null ? null : move.Bounds;
                if (box == null || box.Hidden || box.LocksPosition || !ValidBounds(bounds) || positions.ContainsKey(box.Id))
                    throw new InvalidOperationException("参与联动的格子已变更，请重新拖动。");
                positions.Add(box.Id, locate(box, new Rectangle(bounds.X, bounds.Y, bounds.Width, bounds.Height)));
            }
            string primary = PrimaryMonitor();
            store.Change(state =>
            {
                foreach (var position in positions) state.Place(topology, position.Key, position.Value, primary);
            }, true);
            return true;
        }

        private static bool ApplyBox(GridStore store, GridRenderRequest request)
        {
            var box = store.State.Boxes.SingleOrDefault(item => item.Id == request.Box);
            if (box == null)
                throw new InvalidOperationException("格子已不存在。");
            if (request.Action == "merge")
            {
                store.Change(next => next.MergeBoxes(box.Id, request.Target), true);
                return true;
            }
            if (request.Action == "reorder")
            {
                store.Change(next => next.ReorderTab(box.Id, request.Tab, request.Target, request.ExpectedTabs), true);
                return true;
            }
            if (request.Action == "collapse")
            {
                if (!request.Collapsed.HasValue)
                    throw new InvalidOperationException("没有提供折叠状态。");
                if (box.Collapsed == request.Collapsed.Value)
                    return false;
                store.Change(next => next.Boxes.Single(item => item.Id == request.Box)
                    .Collapsed = request.Collapsed.Value);
                return true;
            }
            if (request.Action == "collapse-mode")
            {
                if (request.CollapseMode == box.DisplayMode)
                    return false;
                store.Change(next => next.Boxes.Single(item => item.Id == box.Id)
                    .SetCollapseMode(request.CollapseMode));
                return true;
            }
            if (!box.Tabs.Any(tab => tab.Id == request.Tab))
                throw new InvalidOperationException("标签已不属于当前格子。");
            if (request.Action == "detach")
            {
                if (box.Tabs.Count < 2)
                    throw new InvalidOperationException("独立格子无需拆分。");
                store.Change(next => next.MoveTab(box.Id, request.Tab, null), true);
                return true;
            }
            if (box.Active == request.Tab)
                return false;
            store.Change(next => next.Boxes.Single(item => item.Id == request.Box).Active = request.Tab);
            return true;
        }

        private string[] ApplyMembers(GridStore store, GridRenderRequest request)
        {
            var tab = store.State.Tabs().SingleOrDefault(item => item.Id == request.Tab);
            if (tab == null || !tab.AcceptsReferences || request.Paths == null ||
                request.Paths.Length == 0 || request.Paths.Length > 4096)
                throw new InvalidOperationException("格子或项目无效。");

            var allowed = new HashSet<string>(request.Action == "group" ? allowedFiles.AsEnumerable() : tab.Items,
                StringComparer.OrdinalIgnoreCase);
            var items = request.Paths.Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
            // 新建、重命名的图标可能比目录通知先到。仅由控制器重新列举桌面，整批验证后再改布局。
            if (request.Action == "group" && readDesktopFiles != null && items.Any(item => !allowed.Contains(item)))
                allowed.UnionWith(readDesktopFiles());
            if (items.Any(item => !allowed.Contains(item)))
                throw new InvalidOperationException("所选项目已隐藏或不在当前格子或桌面列表中，请重新选择。");
            if ((request.Action == "group" || request.Action == "transfer") && items.Any(item => !References.Displayable(item)))
                throw new InvalidOperationException(References.Unavailable);
            if (request.Action == "group")
            {
                if (request.Before != null && !tab.Items.Contains(request.Before, StringComparer.OrdinalIgnoreCase))
                    throw new InvalidOperationException("原文件或放置位置已经改变。");
                if (!items.Contains(request.Before, StringComparer.OrdinalIgnoreCase))
                    store.Change(next => next.Attach(request.Tab, items, request.Before, request.DisplayOrder), true);
            }
            else if (request.Action == "transfer")
            {
                var destination = store.State.Boxes.Where(box => !box.Hidden).SelectMany(box => box.Tabs)
                    .FirstOrDefault(target => target.Id == request.Target && target.Id != tab.Id && target.AcceptsReferences);
                if (destination == null || items.Any(path => !allowedFiles.Contains(path)))
                    throw new InvalidOperationException("文件或目标格子已经改变。");
                store.Change(next => next.Attach(destination.Id, items), true);
            }
            else if (request.Action == "release")
                store.Change(next => next.Release(items), true);
            else
                throw new InvalidOperationException("格子操作无效。");
            return items;
        }

        public void Dispose()
        {
            if (state.Closing) return;
            state.Closing = true;
            // 桌面文件清单只用于活跃会话。关闭通知只保留渲染器核验会话所需的字段。
            if (File.Exists(stateFile))
                try
                {
                    LocalJson.Write(stateFile, new GridRenderState {
                        OwnerPid = state.OwnerPid, OwnerStarted = state.OwnerStarted, Session = state.Session,
                        DesktopLayer = state.DesktopLayer, DesktopStarted = state.DesktopStarted,
                        SettingsOnly = state.SettingsOnly, Isolated = state.Isolated, Closing = true,
                        Revision = state.Revision + 1, PreferenceRows = new GridPreference[0]
                    });
                }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
            try
            {
                if (renderer != null && !renderer.HasExited && !renderer.WaitForExit(1200))
                    renderer.Kill();
            }
            catch (InvalidOperationException) { }
            catch (System.ComponentModel.Win32Exception) { }
            finally
            {
                if (renderer != null) renderer.Dispose();
                renderer = null;
                // 正式桌面的首帧报告也含文件路径。只处理本次会话的报告，隔离验收保留证据。
                if (state.DesktopLayer != null)
                    try
                    {
                        if ((File.GetAttributes(directory) & FileAttributes.ReparsePoint) == 0)
                            File.Delete(Path.Combine(directory, "preview-ready.json"));
                    }
                    catch (IOException) { }
                    catch (UnauthorizedAccessException) { }
            }
        }
    }
}
