using System;
using System.Drawing;
using System.Collections.Generic;
using System.Linq;
using System.Runtime.InteropServices;

namespace SoulDesk.DesktopGrid
{
    // 只声明此次使用的 Shell 查询。占位成员保留 Windows SDK 中的接口顺序。
    internal static class ShellIcons
    {
        [ComImport, Guid("85CB6900-4D95-11CF-960C-0080C7F4EE85"), InterfaceType(ComInterfaceType.InterfaceIsDual)]
        private interface IShellWindows
        {
            void Count(); void Item(); void NewEnum(); void Register(); void RegisterPending();
            void Revoke(); void OnNavigate(); void OnActivated();
            [return: MarshalAs(UnmanagedType.IDispatch)]
            object FindWindowSW(ref object location, ref object root, int windowClass, out int hwnd, int options);
        }

        [ComImport, Guid("6D5140C1-7436-11CE-8034-00AA006009FA"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IServiceProvider
        {
            void QueryService(ref Guid service, ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out IShellBrowser browser);
        }
        [ComImport, Guid("000214E2-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IShellBrowser
        {
            void GetWindow(); void ContextSensitiveHelp(); void InsertMenusSB(); void SetMenuSB(); void RemoveMenusSB();
            void SetStatusTextSB(); void EnableModelessSB(); void TranslateAcceleratorSB(); void BrowseObject();
            void GetViewStateStream(); void GetControlWindow(); void SendControlMsg();
            void QueryActiveShellView(out IShellView view);
        }
        [ComImport, Guid("000214E3-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IShellView { void GetWindow(out IntPtr window); }
        [ComImport, Guid("1AF3A467-214F-4298-908E-06B03E0B39F9"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IFolderView2
        {
            void GetCurrentViewMode(); void SetCurrentViewMode();
            void GetFolder(ref Guid iid, out IntPtr folder);
            void Item(int index, out IntPtr child);
            void ItemCount(uint flags, out int count);
            void Items(); void GetSelectionMarkedItem(); void GetFocusedItem();
            void GetItemPosition(IntPtr child, out Point position);
            void GetSpacing(); void GetDefaultSpacing(); void GetAutoArrange(); void SelectItem(); void SelectAndPositionItems();
            void SetGroupBy(); void GetGroupBy(); void SetViewProperty(); void GetViewProperty();
            void SetTileViewProperties(); void SetExtendedTileViewProperties(); void SetText();
            void SetCurrentFolderFlags(); void GetCurrentFolderFlags(); void GetSortColumnCount();
            void SetSortColumns(); void GetSortColumns(); void GetItem(); void GetVisibleItem(); void GetSelectedItem();
            void GetSelection(); void GetSelectionState(); void InvokeVerbOnSelection(); void SetViewModeAndIconSize();
            void GetViewModeAndIconSize(out uint mode, out int pixels);
        }
        [ComImport, Guid("43826D1E-E718-42EE-BC55-A1E261C37BFE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IShellItem
        {
            void BindToHandler(); void GetParent();
            void GetDisplayName(uint form, [MarshalAs(UnmanagedType.LPWStr)] out string name);
        }
        [DllImport("shell32.dll", PreserveSig = false)]
        private static extern void SHCreateItemWithParent(IntPtr absolute, IntPtr folder, IntPtr child,
            ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out IShellItem item);
        [DllImport("user32.dll")] private static extern IntPtr GetParent(IntPtr window);
        [DllImport("user32.dll")] private static extern bool ClientToScreen(IntPtr window, ref Point point);

        internal sealed class IconPosition
        {
            internal string Id, Label;
            internal Point Anchor, Center;
        }

        internal static List<IconPosition> Read(WindowIdentity icons, int maximumItems)
        {
            object windows = null, desktop = null;
            IShellView view = null;
            IShellBrowser browser = null;
            IntPtr folder = IntPtr.Zero;
            try
            {
                windows = Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("9BA05972-F6A8-11CF-A442-00A0C90A8F39")));
                object location = 0, empty = null;
                const int desktopWindowClass = 8, needDispatch = 1;
                int unused;
                desktop = ((IShellWindows)windows).FindWindowSW(ref location, ref empty, desktopWindowClass, out unused, needDispatch);
                if (desktop == null) throw new InvalidOperationException("未找到 Explorer 桌面视图。");
                var service = new Guid("4C96BE40-915C-11CF-99D3-00AA004AE837");
                var browserId = typeof(IShellBrowser).GUID;
                ((IServiceProvider)desktop).QueryService(ref service, ref browserId, out browser);
                browser.QueryActiveShellView(out view);
                IntPtr window;
                view.GetWindow(out window);
                if (window == IntPtr.Zero || window != GetParent(icons.Hwnd))
                    throw new InvalidOperationException("Shell 返回的视图与当前桌面窗口不一致。");
                var items = (IFolderView2)view;
                uint mode;
                int size;
                items.GetViewModeAndIconSize(out mode, out size);
                if (size <= 0) throw new InvalidOperationException("无法读取桌面图标尺寸。");
                var folderId = new Guid("000214E6-0000-0000-C000-000000000046");
                items.GetFolder(ref folderId, out folder);
                int count;
                const uint allViewItems = 2;
                items.ItemCount(allViewItems, out count);
                if (count < 0 || count > maximumItems) throw new InvalidOperationException("Explorer 显示的项目数量超出可核对的范围。");
                var result = new List<IconPosition>(count);
                var itemId = typeof(IShellItem).GUID;
                for (int i = 0; i < count; i++)
                {
                    IntPtr child = IntPtr.Zero;
                    IShellItem item = null;
                    try
                    {
                        items.Item(i, out child);
                        if (child == IntPtr.Zero) throw new InvalidOperationException("无法读取 Shell 项目标识。");
                        SHCreateItemWithParent(IntPtr.Zero, folder, child, ref itemId, out item);
                        string id, label;
                        // 身份和位置取自同一个子 PIDL，快捷方式保留其自身路径。
                        const uint desktopAbsoluteParsing = 0x80028000;
                        item.GetDisplayName(desktopAbsoluteParsing, out id);
                        item.GetDisplayName(0, out label);
                        Point point;
                        items.GetItemPosition(child, out point);
                        var center = new Point(checked(point.X + size / 2), checked(point.Y + size / 2));
                        if (!ClientToScreen(icons.Hwnd, ref point) || !ClientToScreen(icons.Hwnd, ref center))
                            throw new InvalidOperationException("无法读取图标的屏幕坐标。");
                        result.Add(new IconPosition { Id = id, Label = label, Anchor = point, Center = center });
                    }
                    finally
                    {
                        if (item != null) Marshal.ReleaseComObject(item);
                        if (child != IntPtr.Zero) Marshal.FreeCoTaskMem(child);
                    }
                }
                int after;
                items.ItemCount(allViewItems, out after);
                if (after != count) throw new InvalidOperationException("采集期间桌面项目数量变化。");
                return result;
            }
            finally
            {
                if (folder != IntPtr.Zero) Marshal.Release(folder);
                if (view != null) Marshal.ReleaseComObject(view);
                if (browser != null) Marshal.ReleaseComObject(browser);
                if (desktop != null) Marshal.ReleaseComObject(desktop);
                if (windows != null) Marshal.ReleaseComObject(windows);
            }
        }

        // 接管后原生列表不可见，仍可从同一个 Shell 视图读取项目标识和坐标。
        // 沿用接管时测得的点击区域，新增图标以 Shell 中心点定位，不按文件名猜测身份。
        internal static List<DesktopItem> Refresh(IList<IconPosition> before, IList<IconPosition> after,
            IDictionary<string, DesktopItem> allowed, IList<DesktopItem> previous)
        {
            var known = previous.ToDictionary(item => item.Id, StringComparer.OrdinalIgnoreCase);
            var bounds = new List<DesktopItem>(before.Count);
            foreach (var row in before)
            {
                if (string.IsNullOrEmpty(row.Id)) throw new InvalidOperationException("桌面项目身份缺失。");
                DesktopItem prior;
                if (!known.TryGetValue(row.Id, out prior))
                    prior = previous.FirstOrDefault(item => item.ShellCenter == row.Center) ?? previous.FirstOrDefault();
                Rectangle area;
                if (prior != null)
                {
                    area = prior.NativeBounds;
                    area.Offset(row.Center.X - prior.ShellCenter.X, row.Center.Y - prior.ShellCenter.Y);
                }
                else
                {
                    // 从空桌面开始时没有样本，按图标大小给名称留出空间。
                    int size = Math.Max(16, (row.Center.X - row.Anchor.X) * 2);
                    area = new Rectangle(row.Anchor.X - 10, row.Anchor.Y, size + 20, size + 26);
                }
                bounds.Add(new DesktopItem { Name = row.Label, NativeBounds = area });
            }
            return Bind(before, bounds, after, allowed);
        }

        // 界面边界由两次 Shell 身份快照夹住。标签仅作交叉核对。
        internal static List<DesktopItem> Bind(IList<IconPosition> before, IList<DesktopItem> bounds,
            IList<IconPosition> after, IDictionary<string, DesktopItem> allowed)
        {
            if (before.Count != bounds.Count || before.Count != after.Count)
                throw new InvalidOperationException("采集期间桌面项目数量不一致。");
            var stable = new Dictionary<string, IconPosition>(StringComparer.OrdinalIgnoreCase);
            foreach (var row in after)
            {
                if (string.IsNullOrEmpty(row.Id) || stable.ContainsKey(row.Id))
                    throw new InvalidOperationException("桌面项目身份缺失或重复。");
                stable.Add(row.Id, row);
            }
            var result = new List<DesktopItem>(before.Count);
            var usedBounds = new HashSet<Rectangle>();
            foreach (var row in before)
            {
                IconPosition ending;
                DesktopItem source;
                if (string.IsNullOrEmpty(row.Id) || !allowed.TryGetValue(row.Id, out source))
                    throw new InvalidOperationException("桌面中有不受支持的文件或系统项目。");
                if (!stable.TryGetValue(row.Id, out ending) || ending.Anchor != row.Anchor ||
                    ending.Center != row.Center || ending.Label != row.Label || string.IsNullOrEmpty(row.Label))
                    throw new InvalidOperationException("采集期间桌面项目的身份、名称或位置已变化。");
                stable.Remove(row.Id);
                DesktopItem hit = null;
                foreach (var visible in bounds)
                {
                    if (!visible.NativeBounds.Contains(row.Center)) continue;
                    if (hit != null) throw new InvalidOperationException("桌面图标位置重叠，无法唯一确认边界。");
                    hit = visible;
                }
                if (hit == null || hit.Name != row.Label || !usedBounds.Add(hit.NativeBounds) ||
                    hit.NativeBounds.Width < 5 || hit.NativeBounds.Height < 5)
                    throw new InvalidOperationException("无法核对桌面项目的可见边界。");
                result.Add(new DesktopItem { Id = source.Id, Name = hit.Name, Shared = source.Shared,
                    NativeBounds = hit.NativeBounds, ShellCenter = row.Center });
            }
            return result;
        }
    }
}
