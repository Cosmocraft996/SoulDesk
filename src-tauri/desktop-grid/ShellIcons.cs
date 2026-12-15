using System;
using System.Drawing;
using System.Collections.Generic;
using System.Linq;
using System.Runtime.InteropServices;

namespace SoulDesk.DesktopGrid
{
    // 占位成员保留 Windows SDK 中的接口顺序。所有位置均为当前文件视图的客户区坐标。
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
        internal interface IShellView
        {
            void GetWindow(out IntPtr window);
            void ContextSensitiveHelp();
            [PreserveSig] int TranslateAccelerator(ref KeyMessage message);
            void EnableModeless(); void UIActivate(); void Refresh(); void CreateViewWindow(); void DestroyViewWindow();
            void GetCurrentInfo(); void AddPropertySheetPages(); void SaveViewState(); void SelectItem();
            void GetItemObject(uint selection, ref Guid iid, out IntPtr instance);
        }
        [StructLayout(LayoutKind.Sequential)]
        internal struct KeyMessage
        {
            internal IntPtr Window;
            internal uint Id;
            internal IntPtr WParam, LParam;
            internal uint Time;
            internal Point Point;
            internal uint Private;
        }
        [StructLayout(LayoutKind.Sequential)]
        internal struct SortColumn
        {
            internal Guid Format;
            internal uint Property;
            internal int Direction;
        }
        [ComImport, Guid("1AF3A467-214F-4298-908E-06B03E0B39F9"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        internal interface IFolderView2
        {
            void GetCurrentViewMode(); void SetCurrentViewMode();
            void GetFolder(ref Guid iid, out IntPtr folder);
            void Item(int index, out IntPtr child);
            void ItemCount(uint flags, out int count);
            void Items(); void GetSelectionMarkedItem(); void GetFocusedItem();
            void GetItemPosition(IntPtr child, out Point position);
            void GetSpacing(out Point spacing); void GetDefaultSpacing(); void GetAutoArrange();
            void SelectItem(int index, uint flags);
            void SelectAndPositionItems(uint count,
                [In, MarshalAs(UnmanagedType.LPArray, SizeParamIndex = 0)] IntPtr[] items,
                [In, MarshalAs(UnmanagedType.LPArray, SizeParamIndex = 0)] Point[] positions, uint flags);
            void SetGroupBy(); void GetGroupBy(); void SetViewProperty(); void GetViewProperty();
            void SetTileViewProperties(); void SetExtendedTileViewProperties(); void SetText();
            void SetCurrentFolderFlags(uint mask, uint flags); void GetCurrentFolderFlags(out uint flags);
            void GetSortColumnCount(out int count);
            void SetSortColumns([In, MarshalAs(UnmanagedType.LPArray, SizeParamIndex = 1)] SortColumn[] columns, int count);
            void GetSortColumns([Out, MarshalAs(UnmanagedType.LPArray, SizeParamIndex = 1)] SortColumn[] columns, int count);
            void GetItem(int index, ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out IShellItem item);
            void GetVisibleItem(); void GetSelectedItem();
            void GetSelection(); void GetSelectionState(); void InvokeVerbOnSelection();
            void SetViewModeAndIconSize(uint mode, int pixels);
            void GetViewModeAndIconSize(out uint mode, out int pixels);
        }
        [ComImport, Guid("43826D1E-E718-42EE-BC55-A1E261C37BFE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        internal interface IShellItem
        {
            void BindToHandler(); void GetParent();
            void GetDisplayName(uint form, [MarshalAs(UnmanagedType.LPWStr)] out string name);
        }
        [DllImport("shell32.dll", PreserveSig = false)]
        internal static extern void SHCreateItemWithParent(IntPtr absolute, IntPtr folder, IntPtr child,
            ref Guid iid, [MarshalAs(UnmanagedType.Interface)] out IShellItem item);
        [DllImport("user32.dll")] private static extern IntPtr GetParent(IntPtr window);
        [DllImport("user32.dll")] private static extern bool ClientToScreen(IntPtr window, ref Point point);

        internal sealed class IconPosition
        {
            internal string Id, Label;
            internal Point Anchor, Center;
        }

        internal static T WithDesktop<T>(WindowIdentity icons, Func<IFolderView2, T> read)
        {
            object windows = null, desktop = null;
            IShellView view = null;
            IShellBrowser browser = null;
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
                if (window == IntPtr.Zero || window != GetParent(icons.Hwnd) || !ShellDesktop.Matches(icons))
                    throw new InvalidOperationException("Shell 返回的视图与当前桌面窗口不一致。");
                return read((IFolderView2)view);
            }
            finally
            {
                if (view != null) Marshal.ReleaseComObject(view);
                if (browser != null) Marshal.ReleaseComObject(browser);
                if (desktop != null) Marshal.ReleaseComObject(desktop);
                if (windows != null) Marshal.ReleaseComObject(windows);
            }
        }

        internal static List<IconPosition> Read(WindowIdentity icons, int maximumItems)
        {
            return WithDesktop(icons, items => Read(icons.Hwnd, items, maximumItems));
        }

        // 筛选只依赖 Shell 的完整项目标识。部分桌面能列出项目，但不能提供图标坐标或排序列。
        internal static HashSet<string> Members(IFolderView2 items)
        {
            var rows = Read(IntPtr.Zero, items, 16384, identitiesOnly: true);
            var members = new HashSet<string>(rows.Select(item => item.Id), StringComparer.OrdinalIgnoreCase);
            if (members.Count != rows.Count || members.Any(string.IsNullOrEmpty))
                throw new InvalidOperationException("Windows 返回了空白或重复的桌面项目标识。");
            return members;
        }

        // 读取和还原位置使用同一个子 PIDL，不按显示名称或索引寻找目标。
        private static List<IconPosition> Read(IntPtr window, IFolderView2 items, int maximumItems,
            IDictionary<string, Point> place = null, bool identitiesOnly = false)
        {
            var children = new List<IntPtr>();
            var destinations = new List<Point>();
            IntPtr folder = IntPtr.Zero;
            try
            {
                int size = 0;
                if (!identitiesOnly)
                {
                    uint mode;
                    items.GetViewModeAndIconSize(out mode, out size);
                    if (size <= 0) throw new InvalidOperationException("无法读取桌面图标尺寸。");
                }
                var folderId = new Guid("000214E6-0000-0000-C000-000000000046");
                items.GetFolder(ref folderId, out folder);
                int count;
                const uint allViewItems = 2;
                items.ItemCount(allViewItems, out count);
                if (count < 0 || count > maximumItems)
                    throw new InvalidOperationException("Explorer 显示的项目数量超出可核对的范围。");
                var result = new List<IconPosition>(count);
                for (int i = 0; i < count; i++)
                {
                    IntPtr child = IntPtr.Zero;
                    IShellItem item = null;
                    try
                    {
                        items.Item(i, out child);
                        if (child == IntPtr.Zero) throw new InvalidOperationException("无法读取 Shell 项目标识。");
                        var itemId = typeof(IShellItem).GUID;
                        SHCreateItemWithParent(IntPtr.Zero, folder, child, ref itemId, out item);
                        string id, label = null;
                        item.GetDisplayName(0x80028000, out id);
                        if (identitiesOnly)
                        {
                            result.Add(new IconPosition { Id = id });
                            continue;
                        }
                        Point point;
                        items.GetItemPosition(child, out point);
                        var center = Point.Empty;
                        if (window != IntPtr.Zero)
                        {
                            if (!HasPosition(point)) throw new InvalidOperationException("桌面项目正在排列。");
                            center = new Point(checked(point.X + size / 2), checked(point.Y + size / 2));
                            item.GetDisplayName(0, out label);
                            if (!ClientToScreen(window, ref point) || !ClientToScreen(window, ref center))
                                throw new InvalidOperationException("无法读取图标的屏幕坐标。");
                        }
                        result.Add(new IconPosition { Id = id, Label = label, Anchor = point, Center = center });
                        Point destination;
                        if (place != null && place.TryGetValue(id, out destination) && HasPosition(destination) &&
                            destination != point)
                        {
                            children.Add(child);
                            destinations.Add(destination);
                            child = IntPtr.Zero;
                        }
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
                if (children.Count != 0)
                    items.SelectAndPositionItems((uint)children.Count, children.ToArray(), destinations.ToArray(),
                        0x80000000 | 0x40000000 | 0x80); // 保持选择与焦点，只移动明确匹配的项目。
                return result;
            }
            finally
            {
                foreach (var child in children) Marshal.FreeCoTaskMem(child);
                if (folder != IntPtr.Zero) Marshal.Release(folder);
            }
        }

        // Shell 刷新时可能已经列出项目，但暂时用 INT_MAX 表示尚未确定的位置。
        internal static bool HasPosition(Point point)
        {
            return point.X != int.MaxValue && point.Y != int.MaxValue && point.X != int.MinValue && point.Y != int.MinValue;
        }

        internal sealed class Layout
        {
            private const uint Arrange = 1, Snap = 4;
            internal uint Flags, Mode;
            internal int Size;
            internal Point Spacing;
            internal SortColumn[] Sort;
            internal Dictionary<string, Point> Positions;

            internal static Layout Capture(IFolderView2 items)
            {
                var layout = new Layout();
                items.GetCurrentFolderFlags(out layout.Flags);
                items.GetViewModeAndIconSize(out layout.Mode, out layout.Size);
                items.GetSpacing(out layout.Spacing);
                int columns;
                items.GetSortColumnCount(out columns);
                if (columns < 0 || columns > 64) throw new InvalidOperationException("无法读取 Windows 排序设置。");
                layout.Sort = new SortColumn[columns];
                if (columns > 0) items.GetSortColumns(layout.Sort, columns);
                layout.Positions = Read(IntPtr.Zero, items, 16384)
                    .ToDictionary(item => item.Id, item => item.Anchor, StringComparer.OrdinalIgnoreCase);
                return layout;
            }

            internal void Apply(IFolderView2 items, Layout baseline = null)
            {
                // 首次把 Windows 的排列复制到筛选视图。退出时仅同步用户实际改过的选项和位置。
                if (baseline == null || Size != baseline.Size || Mode != baseline.Mode)
                {
                    uint mode;
                    int size;
                    items.GetViewModeAndIconSize(out mode, out size);
                    if (mode != Mode || size != Size) items.SetViewModeAndIconSize(Mode, Size);
                }
                if (Sort.Length > 0 && (baseline == null || !Sort.SequenceEqual(baseline.Sort)))
                    items.SetSortColumns(Sort, Sort.Length);
                uint mask = (Arrange | Snap) & (baseline == null ? uint.MaxValue : Flags ^ baseline.Flags);
                if (mask != 0) items.SetCurrentFolderFlags(mask, Flags & mask);
                if ((Flags & Arrange) == 0)
                {
                    var positions = Positions;
                    if (baseline != null)
                        positions = Positions.Where(entry => baseline.Positions.ContainsKey(entry.Key) &&
                            HasPosition(baseline.Positions[entry.Key]) &&
                            baseline.Positions[entry.Key] != entry.Value).ToDictionary(entry => entry.Key,
                                entry => entry.Value, StringComparer.OrdinalIgnoreCase);
                    if (positions.Count != 0) Read(IntPtr.Zero, items, 16384, positions);
                }
            }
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
