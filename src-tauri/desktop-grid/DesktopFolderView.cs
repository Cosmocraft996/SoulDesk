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
        private IExplorerBrowser browser;
        private bool initialized, listening;
        private IntPtr list, shellWindow;
        private ShellIcons.Layout original, baseline, pending;
        private WindowIdentity source;
        internal ShellIcons.IShellView View { get; private set; }
        internal ShellIcons.IFolderView2 Items { get { return (ShellIcons.IFolderView2)View; } }
        internal bool Loading { get { return loading.IsRunning; } }

        [DllImport("shell32.dll", PreserveSig = false)]
        private static extern void SHGetSpecialFolderLocation(IntPtr owner, int folder, out IntPtr pidl);
        [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
        private static extern void SHParseDisplayName(string path, IntPtr bind, out IntPtr id, uint attrs, IntPtr output);
        [DllImport("user32.dll")] private static extern IntPtr GetParent(IntPtr window);
        [DllImport("user32.dll", EntryPoint = "SendMessageW")]
        private static extern IntPtr SendMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
        [StructLayout(LayoutKind.Sequential)]
        private struct WindowArea { internal int Left, Top, Right, Bottom; }
        [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr window, out WindowArea area);
        [DllImport("user32.dll")] private static extern bool IsChild(IntPtr window, IntPtr child);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern bool SetProp(IntPtr window, string name, IntPtr value);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr GetProp(IntPtr window, string name);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr RemoveProp(IntPtr window, string name);
        [DllImport("user32.dll")] private static extern int GetMessageTime();
        [DllImport("user32.dll")] private static extern uint GetMessagePos();
        [DllImport("user32.dll")] private static extern bool PaintDesktop(IntPtr dc);
        [DllImport("kernel32.dll")] private static extern uint GetCurrentProcessId();

        protected override void OnPaintBackground(PaintEventArgs e)
        {
            // 透明系统列表请求父窗口擦除背景时，交给 Windows 绘制桌面，避免露出格子的底色。
            if (source != null)
            {
                IntPtr dc = e.Graphics.GetHdc();
                try { if (PaintDesktop(dc)) return; }
                finally { e.Graphics.ReleaseHdc(dc); }
            }
            base.OnPaintBackground(e);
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
        }

        internal static void Withdraw(IntPtr owner)
        {
            RemoveProp(owner, ActiveProperty);
        }

        internal static HashSet<string> Exclusions(IEnumerable<GridTab> tabs, IEnumerable<string> folders)
        {
            var parents = new HashSet<string>(folders, StringComparer.OrdinalIgnoreCase);
            return new HashSet<string>(tabs.Where(tab => tab.AcceptsReferences).SelectMany(tab => tab.Items)
                .Where(path => References.IsLocalPath(path) && parents.Contains(Path.GetDirectoryName(path))),
                StringComparer.OrdinalIgnoreCase);
        }

        internal void PrepareDesktop(WindowIdentity desktop, HashSet<string> excluded)
        {
            source = desktop;
            original = ShellIcons.WithDesktop(desktop, ShellIcons.Layout.Capture);
            filter.Original = new HashSet<string>(original.Positions.Keys, StringComparer.OrdinalIgnoreCase);
            filter.DesktopFolders = new HashSet<string>(ShellDesktop.Folders(), StringComparer.OrdinalIgnoreCase);
            WindowArea area;
            if (!GetWindowRect(desktop.Hwnd, out area) || area.Right <= area.Left || area.Bottom <= area.Top)
                throw new InvalidOperationException("无法读取 Windows 桌面范围。");
            var parent = GetParent(desktop.Hwnd);
            if (parent == IntPtr.Zero || !ShellDesktop.Matches(desktop))
                throw new InvalidOperationException("Windows 桌面窗口已经变化。");
            Prepare(parent, Rectangle.FromLTRB(area.Left, area.Top, area.Right, area.Bottom));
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
            loading.Restart();
        }

        internal void ChangeFilter(HashSet<string> excluded)
        {
            if (filter.Excluded.SetEquals(excluded)) return;
            if (View != null && !Loading)
            {
                pending = ShellIcons.Layout.Capture(Items);
                if (original != null)
                    foreach (var pair in original.Positions)
                        if (!pending.Positions.ContainsKey(pair.Key)) pending.Positions.Add(pair.Key, pair.Value);
            }
            filter.Excluded = excluded;
            loading.Restart();
            if (View != null) View.Refresh();
        }

        internal bool Ready()
        {
            if (!Loading) return true;
            if (loading.ElapsedMilliseconds > 7000)
                throw new InvalidOperationException("Windows 文件视图未能完成核对。");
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
                var shown = ShellIcons.Layout.Capture(Items);
                if (shown.Positions.Keys.Any(filter.Excluded.Contains)) return false;
                if (original != null && original.Positions.Keys.Any(id => !filter.Excluded.Contains(id) &&
                    !shown.Positions.ContainsKey(id) && (!References.IsLocalPath(id) || File.Exists(id) || Directory.Exists(id))))
                    return false;
                list = Native.FindWindowEx(shellWindow, IntPtr.Zero, "SysListView32", null);
                if (list == IntPtr.Zero) return false;
                if (pending != null)
                {
                    // Shell 新建视图可能使用另一套图标间距。只修改本进程的列表，不向 Explorer 发列表消息。
                    uint pid;
                    Native.GetWindowThreadProcessId(list, out pid);
                    if (pid != GetCurrentProcessId())
                        throw new InvalidOperationException("筛选视图不属于当前格子进程。");
                    if (shown.Mode != pending.Mode || shown.Size != pending.Size)
                        Items.SetViewModeAndIconSize(pending.Mode, pending.Size);
                    var gap = pending.Spacing;
                    if (gap.X >= 4 && gap.X <= 4096 && gap.Y >= 4 && gap.Y <= 4096)
                        SendMessage(list, 0x1000 + 53, IntPtr.Zero, new IntPtr(gap.X | (gap.Y << 16)));
                    pending.Apply(Items);
                }
                var placed = ShellIcons.Layout.Capture(Items);
                if (baseline == null) baseline = placed;
                else
                    foreach (var pair in placed.Positions)
                        if (!baseline.Positions.ContainsKey(pair.Key)) baseline.Positions.Add(pair.Key, pair.Value);
                if (!SetProp(list, ViewProperty, new IntPtr(1)))
                    throw new InvalidOperationException("无法标记桌面文件列表。");
                if (!listening)
                {
                    Application.AddMessageFilter(this);
                    listening = true;
                }
                pending = null;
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
            if (source == null || View == null || Loading || baseline == null || !ShellDesktop.Matches(source)) return;
            var active = ShellIcons.Layout.Capture(Items);
            ShellIcons.WithDesktop(source, items => { active.Apply(items, baseline); return true; });
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing && browser != null)
            {
                if (listening) Application.RemoveMessageFilter(this);
                listening = false;
                if (list != IntPtr.Zero) RemoveProp(list, ViewProperty);
                try { if (initialized) browser.Destroy(); }
                catch (COMException) { }
                if (View != null) Marshal.ReleaseComObject(View);
                View = null;
                Marshal.ReleaseComObject(browser);
                browser = null;
            }
            base.Dispose(disposing);
        }
    }
}
