using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Windows.Forms;

namespace SoulDesk.DesktopGrid
{
    // Windows 需要可见的 COM 类型才能回调 IFolderFilter。只把筛选接口暴露给当前系统视图。
    [ComVisible(true), Guid("9CC22886-DC8E-11D2-B1D0-00C04F8EEB3E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface IFolderFilter
    {
        [PreserveSig] int ShouldShow(IntPtr folder, IntPtr directory, IntPtr child);
        [PreserveSig] int GetEnumFlags(IntPtr folder, IntPtr directory, IntPtr owner, ref uint flags);
    }

    [ComVisible(true), ClassInterface(ClassInterfaceType.None)]
    public sealed class DesktopItemFilter : IFolderFilter
    {
        internal volatile HashSet<string> Excluded;
        internal HashSet<string> Original, DesktopFolders;

        public int GetEnumFlags(IntPtr folder, IntPtr directory, IntPtr owner, ref uint flags) { return 0; }

        public int ShouldShow(IntPtr folder, IntPtr directory, IntPtr child)
        {
            ShellIcons.IShellItem item = null;
            try
            {
                Guid iid = typeof(ShellIcons.IShellItem).GUID;
                ShellIcons.SHCreateItemWithParent(directory, folder, child, ref iid, out item);
                string id;
                item.GetDisplayName(0x80028000, out id);
                if (id == null) return 0;
                if (Excluded.Contains(id)) return 1;
                if (Original == null || Original.Contains(id)) return 0;
                // 桌面命名空间还会返回未启用的系统图标，新增项目只接收真实桌面子项。
                return References.IsLocalPath(id) && DesktopFolders.Contains(Path.GetDirectoryName(id)) ? 0 : 1;
            }
            catch (COMException) { return 0; }
            finally { if (item != null) Marshal.ReleaseComObject(item); }
        }
    }

    // 使用 Windows 自带的桌面文件视图。只筛掉格内引用，选择、排列、键盘和菜单都由 Shell 处理。
    internal sealed class DesktopFolderView : DesktopSurface, IMessageFilter
    {
        [ComImport, Guid("DFD3B6B5-C10C-4BE9-85F6-A66969F402F6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IExplorerBrowser
        {
            void Initialize(IntPtr host, ref Rectangle area, ref FolderSettings settings);
            void Destroy(); void SetRect(); void SetPropertyBag(); void SetEmptyText(); void SetFolderSettings();
            void Advise(); void Unadvise(); void SetOptions(uint options); void GetOptions();
            void BrowseToIDList(IntPtr pidl, uint flags);
            void BrowseToObject(); void FillFromObject(); void RemoveAll();
            void GetCurrentView(ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out ShellIcons.IShellView view);
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct FolderSettings { internal uint Mode, Flags; }

        [ComImport, Guid("C0A651F5-B48B-11D2-B5ED-006097C686F6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IFolderFilterSite
        {
            void SetFilter([MarshalAs(UnmanagedType.IUnknown)] object filter);
        }

        private const string ViewProperty = "SoulDesk.DesktopGrid.ShellView";
        private const string ActiveProperty = "SoulDesk.DesktopGrid.FilteredView";
        private readonly DesktopItemFilter filter = new DesktopItemFilter();
        private readonly Stopwatch loading = new Stopwatch();
        private readonly Stopwatch handoff = new Stopwatch();
        private string waitingFor;
        private IExplorerBrowser browser;
        private bool initialized, listening, refreshPending, retriedStaleView;
        private IntPtr list, shellWindow;
        private WindowArea[] workAreas;
        private FolderBackground background;
        private Bitmap wallpaper;
        private ShellIcons.Layout original, baseline, pending;
        private WindowIdentity source;
        internal ShellIcons.IShellView View { get; private set; }
        internal ShellIcons.IFolderView2 Items { get { return (ShellIcons.IFolderView2)View; } }
        internal bool Loading { get { return loading.IsRunning; } }
        internal HashSet<string> Excluded { get { return filter.Excluded; } }

        [DllImport("shell32.dll", PreserveSig = false)]
        private static extern void SHGetSpecialFolderLocation(IntPtr owner, int folder, out IntPtr pidl);
        [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
        private static extern void SHParseDisplayName(string path, IntPtr bind, out IntPtr id, uint attrs, IntPtr output);
        [DllImport("user32.dll")] private static extern IntPtr GetParent(IntPtr window);
        [DllImport("user32.dll", EntryPoint = "SendMessageW")]
        private static extern IntPtr SendMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
        [StructLayout(LayoutKind.Sequential)]
        private struct WindowArea { internal int Left, Top, Right, Bottom; }
        [DllImport("user32.dll", EntryPoint = "SendMessageW")]
        private static extern IntPtr SendWorkAreas(IntPtr window, uint message, IntPtr count, [In] WindowArea[] areas);
        [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr window, out WindowArea area);
        [DllImport("user32.dll")] private static extern bool IsChild(IntPtr window, IntPtr child);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern bool SetProp(IntPtr window, string name, IntPtr value);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr GetProp(IntPtr window, string name);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr RemoveProp(IntPtr window, string name);
        [DllImport("user32.dll")] private static extern int GetMessageTime();
        [DllImport("user32.dll")] private static extern uint GetMessagePos();
        [DllImport("user32.dll")] private static extern bool InvalidateRect(IntPtr window, IntPtr rect, bool erase);
        [DllImport("kernel32.dll")] private static extern uint GetCurrentProcessId();
        [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();

        // 透明列表向直接父窗口 SHELLDLL_DefView 请求背景，消息不会传到外层窗体。
        // 只接管当前线程创建的文件视图的背景绘制，图标、选择和菜单仍由 Shell 处理。
        private sealed class FolderBackground : NativeWindow
        {
            private const int EraseBackground = 0x14, PrintClient = 0x318;
            private readonly DesktopFolderView surface;
            private bool painted;
            internal FolderBackground(DesktopFolderView surface) { this.surface = surface; }

            internal bool TryVerify(IntPtr list)
            {
                // 在隐藏原图标前验证真实列表的绘制路径，不读取桌面像素。
                using (var sample = new Bitmap(1, 1))
                using (var graphics = Graphics.FromImage(sample))
                {
                    var dc = graphics.GetHdc();
                    painted = false;
                    try { SendMessage(list, PrintClient, dc, new IntPtr(0xC)); }
                    finally { graphics.ReleaseHdc(dc); }
                    if (!painted) return false;
                }
                InvalidateRect(list, IntPtr.Zero, true);
                return true;
            }

            protected override void WndProc(ref Message message)
            {
                if ((message.Msg == PrintClient || message.Msg == EraseBackground) && message.WParam != IntPtr.Zero)
                {
                    using (var graphics = Graphics.FromHdc(message.WParam))
                        surface.DrawBackground(graphics);
                    painted = true;
                    message.Result = new IntPtr(1);
                    return;
                }
                base.WndProc(ref message);
            }
        }

        private static bool OnCurrentThread(IntPtr window)
        {
            uint pid;
            return Native.GetWindowThreadProcessId(window, out pid) == GetCurrentThreadId() && pid == GetCurrentProcessId();
        }

        // Windows 自动排列从第一个工作区开始。副屏在左侧或上方时，主屏原点不在列表左上角。
        internal void ConfigureWorkAreas(Rectangle desktop, IEnumerable<Rectangle> primaryFirst)
        {
            workAreas = primaryFirst.Select(area => Rectangle.Intersect(desktop, area))
                .Where(area => area.Width > 0 && area.Height > 0)
                .Take(16) // LV_MAX_WORKAREAS
                .Select(area => new WindowArea {
                    Left = area.Left - desktop.Left, Top = area.Top - desktop.Top,
                    Right = area.Right - desktop.Left, Bottom = area.Bottom - desktop.Top
                }).ToArray();
        }

        private void PrepareList(IntPtr current)
        {
            if (GetParent(current) != shellWindow || !OnCurrentThread(shellWindow) || !OnCurrentThread(current))
                throw new InvalidOperationException("无法核对桌面文件视图的归属。");
            if (current != list && workAreas != null && workAreas.Length > 1)
                SendWorkAreas(current, 0x1000 + 65, new IntPtr(workAreas.Length), workAreas); // LVM_SETWORKAREAS
            list = current;
            if (background == null) background = new FolderBackground(this);
            if (background.Handle != shellWindow)
            {
                if (background.Handle != IntPtr.Zero) background.ReleaseHandle();
                background.AssignHandle(shellWindow);
            }
        }

        private void DrawBackground(Graphics graphics)
        {
            if (wallpaper == null) graphics.Clear(BackColor);
            else graphics.DrawImageUnscaled(wallpaper, Point.Empty);
        }

        protected override void OnPaintBackground(PaintEventArgs e)
        {
            DrawBackground(e.Graphics);
        }

        internal void RefreshWallpaper()
        {
            if (source == null) return;
            Bitmap image;
            try { image = DesktopWallpaper.Load(ScreenBounds); }
            catch (InvalidOperationException)
            {
                // 壁纸轮换时原图可能暂时不可读，已就绪的文件视图继续用上一帧。
                if (wallpaper == null) throw;
                return;
            }
            SetWallpaper(image);
        }

        internal void SetWallpaper(Bitmap image)
        {
            var previous = wallpaper;
            wallpaper = image;
            if (previous != null) previous.Dispose();
            if (list != IntPtr.Zero) InvalidateRect(list, IntPtr.Zero, true);
        }

        internal static bool Active(GridLease lease)
        {
            var window = GetProp(lease.Owner.Hwnd, ActiveProperty);
            uint pid;
            return window != IntPtr.Zero && Native.GetWindowThreadProcessId(window, out pid) != 0 &&
                pid == lease.Owner.Pid && IsChild(GetParent(lease.Desktop.Hwnd), window) &&
                GetProp(window, ViewProperty) != IntPtr.Zero && Native.IsWindowVisible(window);
        }

        internal void Present(IntPtr owner)
        {
            ShowSurface();
            if (!Native.IsWindowVisible(list) || !SetProp(owner, ActiveProperty, list))
                throw new InvalidOperationException("无法确认 Windows 文件视图的归属。");
            handoff.Restart();
        }

        internal bool HandoffComplete(IntPtr originalList)
        {
            // 筛选完成后仍要等守护进程让出原列表，不能只限制枚举阶段的耗时。
            if (!Native.IsWindow(originalList))
                throw new InvalidOperationException("Windows 原图标列表已重建。");
            if (!Native.IsWindowVisible(originalList))
            {
                handoff.Stop();
                return true;
            }
            if (handoff.ElapsedMilliseconds >= 5000)
                throw new InvalidOperationException("Windows 桌面未让出原图标列表。");
            return false;
        }

        internal static void Withdraw(IntPtr owner)
        {
            RemoveProp(owner, ActiveProperty);
        }

        internal static HashSet<string> Exclusions(IEnumerable<GridTab> tabs, IEnumerable<string> folders,
            IEnumerable<DesktopItem> available = null)
        {
            var parents = new HashSet<string>(folders, StringComparer.OrdinalIgnoreCase);
            var excluded = new HashSet<string>(tabs.Where(tab => tab.AcceptsReferences).SelectMany(tab => tab.Items)
                .Where(path => References.IsLocalPath(path) && parents.Contains(Path.GetDirectoryName(path))),
                StringComparer.OrdinalIgnoreCase);
            // 已归类的文件后来变为隐藏或不可访问时，不替 Windows 隐藏它，保留原布局引用。
            if (available != null) excluded.IntersectWith(available.Select(item => item.Id));
            return excluded;
        }

        internal void PrepareDesktop(WindowIdentity desktop, HashSet<string> excluded)
        {
            source = desktop;
            original = ShellIcons.WithDesktop(desktop, items =>
            {
                var layout = TryCaptureLayout(items);
                filter.Original = layout == null ? ShellIcons.Members(items) :
                    new HashSet<string>(layout.Positions.Keys, StringComparer.OrdinalIgnoreCase);
                return layout;
            });
            filter.DesktopFolders = new HashSet<string>(ShellDesktop.Folders(), StringComparer.OrdinalIgnoreCase);
            WindowArea area;
            if (!GetWindowRect(desktop.Hwnd, out area) || area.Right <= area.Left || area.Bottom <= area.Top)
                throw new InvalidOperationException("无法读取 Windows 桌面范围。");
            var parent = GetParent(desktop.Hwnd);
            if (parent == IntPtr.Zero || !ShellDesktop.Matches(desktop))
                throw new InvalidOperationException("Windows 桌面窗口已经变化。");
            Prepare(parent, Rectangle.FromLTRB(area.Left, area.Top, area.Right, area.Bottom));
            ConfigureWorkAreas(ScreenBounds, Screen.AllScreens.OrderByDescending(screen => screen.Primary)
                .Select(screen => screen.WorkingArea));
            RefreshWallpaper();
            Initialize(null, excluded);
        }

        // 隔离检查只绑定到新建的样本文件夹，绝不读取、隐藏或写入用户桌面。
        internal void PrepareFixture(string path, HashSet<string> excluded, IntPtr parent = default(IntPtr))
        {
            if (string.IsNullOrEmpty(path) || !Directory.Exists(path))
                throw new ArgumentException("缺少隔离文件夹。");
            Prepare(parent, new Rectangle(0, 0, 880, 600));
            Initialize(path, excluded);
        }

        private void Initialize(string folder, HashSet<string> excluded)
        {
            filter.Excluded = excluded;
            pending = original;
            browser = (IExplorerBrowser)Activator.CreateInstance(
                Type.GetTypeFromCLSID(new Guid("71F96385-DDD6-48D3-A0C1-AE06E8B055FB")));
            // 不在桌面内导航，不写入文件夹浏览记录或覆盖用户的资源管理器视图设置。
            browser.SetOptions(0x01 | 0x08 | 0x40 | 0x80);
            ((IFolderFilterSite)browser).SetFilter(filter);
            var area = ClientRectangle;
            var settings = new FolderSettings
            {
                Mode = original == null ? 1u : original.Mode,
                // 桌面、透明、无边框、无滚动条、靠左排列和独立的视图状态。
                Flags = 0x10000f20 | (original == null ? 1u : original.Flags & 5u)
            };
            browser.Initialize(Handle, ref area, ref settings);
            initialized = true;
            IntPtr pidl;
            if (folder == null) SHGetSpecialFolderLocation(IntPtr.Zero, 0, out pidl);
            else SHParseDisplayName(folder, IntPtr.Zero, out pidl, 0, IntPtr.Zero);
            try { browser.BrowseToIDList(pidl, 0); }
            finally { Marshal.FreeCoTaskMem(pidl); }
            waitingFor = "无法取得 Windows 文件视图";
            loading.Restart();
        }

        internal void ChangeFilter(HashSet<string> excluded)
        {
            if (filter.Excluded.SetEquals(excluded)) return;
            RefreshFilter(excluded);
        }

        // Shell 的目录通知可能把同一路径重建的快捷方式加回列表。只在确实漏出时重筛。
        internal HashSet<string> RecheckFilter()
        {
            if (Loading || View == null) return null;
            var shown = TryReadMembers();
            if (shown == null || !shown.Overlaps(filter.Excluded)) return null;
            var retained = new HashSet<string>(filter.Excluded, StringComparer.OrdinalIgnoreCase);
            retained.ExceptWith(shown);
            RefreshFilter(filter.Excluded);
            return retained;
        }

        // 仅用于可选的排列读写。COM 的未实现、无权限和参数不兼容会映射成不同的 .NET 异常。
        internal static bool TryArrangement(Action operation)
        {
            try { operation(); return true; }
            catch (COMException) { }
            catch (NotImplementedException) { }
            catch (NotSupportedException) { }
            catch (UnauthorizedAccessException) { }
            catch (ArgumentException) { }
            catch (InvalidOperationException) { }
            return false;
        }

        private static ShellIcons.Layout TryCaptureLayout(ShellIcons.IFolderView2 items)
        {
            ShellIcons.Layout result = null;
            TryArrangement(() => result = ShellIcons.Layout.Capture(items));
            return result;
        }

        private HashSet<string> TryReadMembers()
        {
            try { return ShellIcons.Members(Items); }
            catch (COMException) { waitingFor = "Windows 尚未返回桌面项目"; }
            catch (InvalidOperationException error) { waitingFor = error.Message; }
            return null;
        }

        private void RefreshFilter(HashSet<string> excluded)
        {
            if (View != null && !Loading)
            {
                pending = TryCaptureLayout(Items);
                if (original != null && pending != null)
                    foreach (var pair in original.Positions)
                        if (!pending.Positions.ContainsKey(pair.Key)) pending.Positions.Add(pair.Key, pair.Value);
            }
            filter.Excluded = excluded;
            loading.Restart();
            retriedStaleView = false;
            waitingFor = "Windows 尚未刷新文件视图";
            // BrowseToIDList 已开始枚举时 GetCurrentView 可能还没返回。拿到视图后再用最新名单刷新。
            refreshPending = View == null;
            if (!refreshPending) View.Refresh();
        }

        private bool MatchesFilter(HashSet<string> shown)
        {
            if (shown.Overlaps(filter.Excluded))
            {
                waitingFor = "Windows 仍在显示已入格的图标";
                return false;
            }
            if (filter.Original != null && filter.Original.Any(id => !filter.Excluded.Contains(id) &&
                !shown.Contains(id) && (!References.IsLocalPath(id) || File.Exists(id) || Directory.Exists(id))))
            {
                waitingFor = "Windows 文件视图缺少格外图标";
                return false;
            }
            return true;
        }

        // 排序可能重新触发枚举。每轮只向自建视图应用一次，随后重新核对成员。
        private void ApplyPendingLayout()
        {
            var layout = pending;
            pending = null;
            if (layout == null) return;
            TryArrangement(() =>
            {
                uint mode;
                int size;
                Items.GetViewModeAndIconSize(out mode, out size);
                if (mode != layout.Mode || size != layout.Size)
                    Items.SetViewModeAndIconSize(layout.Mode, layout.Size);
                var gap = layout.Spacing;
                if (gap.X >= 4 && gap.X <= 4096 && gap.Y >= 4 && gap.Y <= 4096)
                    SendMessage(list, 0x1000 + 53, IntPtr.Zero, new IntPtr(gap.X | (gap.Y << 16)));
                layout.Apply(Items);
            });
        }

        internal bool Ready()
        {
            if (!Loading) return true;
            if (loading.ElapsedMilliseconds > 7000)
                throw new InvalidOperationException(waitingFor + "。");
            try
            {
                if (View == null)
                {
                    var iid = typeof(ShellIcons.IShellView).GUID;
                    ShellIcons.IShellView view;
                    browser.GetCurrentView(ref iid, out view);
                    View = view;
                    View.GetWindow(out shellWindow);
                }
                if (refreshPending)
                {
                    View.Refresh();
                    refreshPending = false;
                    return false;
                }
                var shown = TryReadMembers();
                if (shown == null) return false;
                if (!MatchesFilter(shown))
                {
                    // 拖放结束时 Shell 可能仍在返回上一次枚举的结果。给正常异步刷新留出时间，
                    // 然后用当前名单重筛一次，不重建窗口，也不延长本轮交接的超时。
                    if (!retriedStaleView && loading.ElapsedMilliseconds >= 750)
                    {
                        retriedStaleView = true;
                        View.Refresh();
                    }
                    return false;
                }
                var current = Native.FindWindowEx(shellWindow, IntPtr.Zero, "SysListView32", null);
                if (current == IntPtr.Zero) { waitingFor = "未找到 Windows 文件列表"; return false; }
                PrepareList(current);
                ApplyPendingLayout();
                // 刷新后可能先返回完整名单，再恢复绘制。沿用本轮加载期限，等待下一次核对。
                if (!background.TryVerify(list))
                {
                    waitingFor = "Windows 文件列表未能绘制桌面背景";
                    return false;
                }
                var placed = TryCaptureLayout(Items);
                var verified = placed == null ? TryReadMembers() :
                    new HashSet<string>(placed.Positions.Keys, StringComparer.OrdinalIgnoreCase);
                if (verified == null || !MatchesFilter(verified)) return false;
                if (baseline == null) baseline = placed;
                else if (placed != null)
                    foreach (var pair in placed.Positions)
                        if (!baseline.Positions.ContainsKey(pair.Key)) baseline.Positions.Add(pair.Key, pair.Value);
                if (!SetProp(list, ViewProperty, new IntPtr(1)))
                    throw new InvalidOperationException("无法标记桌面文件列表。");
                if (!listening)
                {
                    Application.AddMessageFilter(this);
                    listening = true;
                }
                loading.Stop();
                return true;
            }
            catch (COMException) { return false; } // 异步枚举期间视图暂不可用。
        }

        public bool PreFilterMessage(ref Message message)
        {
            if (View == null || message.Msg < 0x100 || message.Msg > 0x109 ||
                (message.HWnd != shellWindow && !IsChild(shellWindow, message.HWnd))) return false;
            uint point = GetMessagePos();
            var key = new ShellIcons.KeyMessage { Window = message.HWnd, Id = (uint)message.Msg,
                WParam = message.WParam, LParam = message.LParam, Time = (uint)GetMessageTime(),
                Point = new Point((short)point, (short)(point >> 16)) };
            return View.TranslateAccelerator(ref key) == 0;
        }

        internal void SaveArrangement()
        {
            if (source == null || original == null || View == null || Loading || baseline == null || !ShellDesktop.Matches(source)) return;
            var active = ShellIcons.Layout.Capture(Items);
            ShellIcons.WithDesktop(source, items => { active.Apply(items, baseline); return true; });
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing && browser != null)
            {
                if (listening) Application.RemoveMessageFilter(this);
                listening = false;
                if (background != null && background.Handle != IntPtr.Zero) background.ReleaseHandle();
                if (list != IntPtr.Zero) RemoveProp(list, ViewProperty);
                try { if (initialized) browser.Destroy(); }
                catch (COMException) { }
                if (View != null) Marshal.ReleaseComObject(View);
                View = null;
                Marshal.ReleaseComObject(browser);
                browser = null;
            }
            if (disposing && wallpaper != null)
            {
                wallpaper.Dispose();
                wallpaper = null;
            }
            base.Dispose(disposing);
        }
    }
}
