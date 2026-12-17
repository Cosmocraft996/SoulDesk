using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Web.Script.Serialization;

namespace SoulDesk.DesktopGrid
{
    internal static class LocalJson
    {
        private const int Limit = 4 * 1024 * 1024;
        private const int SessionLimit = 16 * 1024 * 1024;
        // 布局和备份仍限 4 MiB。会话还包含文件名、拖动顺序和本次确认，单独限长。
        private static int LimitFor<T>()
        {
            return typeof(T) == typeof(GridRenderState) || typeof(T) == typeof(GridRenderRequest) ||
                typeof(T) == typeof(GridHostReply) ? SessionLimit : Limit;
        }

        private static JavaScriptSerializer Serializer(int limit = Limit)
        {
            return new JavaScriptSerializer { MaxJsonLength = limit, RecursionLimit = 28 };
        }

        internal static T Read<T>(string path, bool consume = false, Action<string> capture = null)
        {
            // 请求由发送端整份原子替换。按打开的文件句柄消费，避免读完再按路径删除时误删后续请求。
            using (var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete,
                4096, consume ? FileOptions.DeleteOnClose : FileOptions.None))
            using (var reader = new StreamReader(file, Encoding.UTF8))
            {
                int limit = LimitFor<T>();
                if (file.Length > limit)
                    throw new InvalidDataException("格子数据超过 " + (limit >> 20) + " MiB。");
                string text = reader.ReadToEnd();
                if (capture != null) capture(text);
                return Serializer(limit).Deserialize<T>(text);
            }
        }

        internal static T TryRead<T>(string path, bool consume = false) where T : class
        {
            try { return Read<T>(path, consume); }
            catch (InvalidDataException) { return null; }
            catch (InvalidCastException) { return null; }
            catch (FormatException) { return null; }
            catch (OverflowException) { return null; }
            catch (IOException) { return null; }
            catch (UnauthorizedAccessException) { return null; }
            catch (ArgumentException) { return null; }
            catch (InvalidOperationException) { return null; }
        }

        internal static T Copy<T>(T value)
        {
            return Serializer().Deserialize<T>(Serializer().Serialize(value));
        }

        internal static byte[] Encode<T>(T value)
        {
            int limit = LimitFor<T>();
            byte[] data = Encoding.UTF8.GetBytes(Serializer(limit).Serialize(value));
            if (data.Length > limit)
                throw new InvalidDataException("格子数据超过 " + (limit >> 20) + " MiB。");
            return data;
        }

        internal static void Write<T>(string path, T value, string backup = null)
        {
            WriteBytes(path, Encode(value), backup);
        }

        internal static void WriteBytes(string path, byte[] data, string backup = null)
        {
            string pending = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
            try
            {
                using (var file = new FileStream(pending, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                {
                    file.Write(data, 0, data.Length);
                    file.Flush(true);
                }
                if (File.Exists(path))
                    Replace(pending, path, backup);
                else
                    File.Move(pending, path);
            }
            finally
            {
                if (File.Exists(pending))
                    File.Delete(pending);
            }
        }

        private static void Replace(string pending, string path, string backup)
        {
            // 共享冲突或系统暂时无法移走旧文件时，两份文件仍在原位。只重试同一次原子替换。
            // 拖放保存布局还要轮换备份，给旧文件的占用者多两次释放机会，不延长心跳等会话写入。
            int retries = backup == null ? 3 : 5;
            for (int attempt = 0; ; attempt++)
            {
                try { File.Replace(pending, path, backup, true); return; }
                catch (IOException error)
                {
                    int code = error.HResult & 0xffff;
                    if (attempt >= retries || (code != 32 && code != 33 && code != 1175)) throw;
                    System.Threading.Thread.Sleep(12 << attempt);
                }
            }
        }
    }

    public sealed class GridTab
    {
        public string Id = GridState.NewId();
        public string Name = "新格子";
        public string Folder;
        public bool Search;
        internal bool AcceptsReferences { get { return !Search && Folder == null; } }
        public string Rules;
        public string Sort = "manual";
        public bool? SortDescending;
        public bool List;
        public bool StackByType;
        public bool? AutoStack;
        public double? IconSize;
        public string FolderOpen;
        public Dictionary<string, string> StackSettings = new Dictionary<string, string>();
        public Dictionary<string, string> Artwork = new Dictionary<string, string>();
        public List<string> Items = new List<string>();

        internal static readonly string[] SortModes = { "manual", "name", "type", "date", "size" };
        internal bool Descending { get { return SortDescending ?? (Sort == "date" || Sort == "size"); } }

        internal void ChangeSort(string mode)
        {
            if (!SortModes.Contains(mode))
                throw new InvalidOperationException("排序方式无效。");
            SortDescending = mode != "manual" && Sort == mode && !Descending;
            Sort = mode;
        }
    }

    public sealed class GridBox
    {
        public string Id = GridState.NewId();
        public bool Collapsed;
        public bool Locked;
        public bool? PositionLocked;
        public bool? SizeLocked;
        public bool Hidden;
        public string ExpansionDirection;
        public double? CapsuleWidth;
        public string GroupNavigation;
        public string GroupTitleDisplay;
        public bool? GroupWheel;
        public bool GroupHover;
        public bool? GroupHoverOverride;
        public string BoundMonitor;
        public bool HoverExpand = true;
        public string CollapseMode;
        public string Active;
        public string Color = "#283635";
        public int Opacity = 90;
        public bool UseCustomOpacity;
        // 旧布局只有数值。与 WinUI 的兼容读取保持一致，不向布局增加新字段。
        internal int? OpacityOverride { get { return UseCustomOpacity || Opacity != 90 ? (int?)Opacity : null; } }
        public List<GridTab> Tabs = new List<GridTab>();

        internal const string Smart = "Smart", Click = "Click", Expanded = "Expanded", SystemDefault = "System";
        internal static readonly string[] CollapseModes = { SystemDefault, Smart, Click, Expanded };
        internal static readonly string[] CollapseLabels = { "跟随默认", "悬停自动展开", "单击展开", "始终展开" };

        internal string DisplayMode { get { return CollapseMode ?? (HoverExpand ? Smart : Click); } }
        internal bool LocksPosition { get { return PositionLocked ?? Locked; } }
        internal bool LocksSize { get { return SizeLocked ?? Locked; } }
        internal static bool IsExpansionDirection(string value)
        {
            return value == null || value == "Auto" || value == "Down" || value == "Up";
        }
        internal static bool IsCapsuleWidth(double? width)
        {
            return !width.HasValue || (width.Value >= 1 && width.Value <= 4096);
        }
        internal void SetCollapseMode(string mode)
        {
            if (!CollapseModes.Contains(mode))
                throw new InvalidOperationException("格子展开方式无效。");
            if (mode == DisplayMode)
                return;
            CollapseMode = mode;
            HoverExpand = mode == Smart || mode == SystemDefault;
            Collapsed = mode != Expanded;
        }

        internal GridTab Current()
        {
            return Tabs.FirstOrDefault(tab => tab.Id == Active) ?? Tabs[0];
        }

        internal GridBox OfflineCapsule()
        {
            var copy = (GridBox)MemberwiseClone();
            copy.SetCollapseMode(Smart);
            copy.Collapsed = true;
            return copy;
        }

        internal GridBox SplitOff(GridTab tab)
        {
            var copy = (GridBox)MemberwiseClone();
            copy.Id = GridState.NewId();
            copy.Active = tab.Id;
            copy.Tabs = new List<GridTab> { tab };
            return copy;
        }
    }

    public sealed class GridPosition
    {
        public string Monitor;
        public double X;
        public double Y;
        public int Width = 324;
        public int Height = 255;
    }

    public sealed class GridStackRule
    {
        public string Id = GridState.NewId();
        public string Name;
        public List<string> Extensions = new List<string>();
        public override string ToString() { return Name + "  ·  " + string.Join(", ", Extensions); }
    }

    public sealed class GridState
    {
        internal const int MaximumBoxes = 64;
        internal const int MaximumTabsPerBox = 24;
        public int Schema = 1;
        public bool AutoSort;
        public bool IncludePublic;
        public bool SearchIndexed = true;
        public string DefaultCollapseMode = GridBox.Smart;
        public string CapsuleBar;
        public int CapsuleSpacing = 8;
        public List<string> CapsuleOrder = new List<string>();
        public bool CoordinatedMove = true;
        public List<GridStackRule> StackRules = new List<GridStackRule>();
        public string EverythingCli;
        public Dictionary<string, string> Preferences = new Dictionary<string, string>(StringComparer.Ordinal);
        public string NewWidgetMonitor;
        // 布局文件必须明确包含格子列表，避免将缺少内容的 JSON 当成空桌面。
        public List<GridBox> Boxes;
        public Dictionary<string, Dictionary<string, GridPosition>> Layouts =
            new Dictionary<string, Dictionary<string, GridPosition>>();

        internal static string NewId() { return Guid.NewGuid().ToString("N"); }

        internal static GridState Empty() { return new GridState { Boxes = new List<GridBox>() }; }

        internal IEnumerable<GridTab> Tabs() { return Boxes.SelectMany(box => box.Tabs); }

        internal void SetDefaultCollapseMode(string mode)
        {
            if (mode == DefaultCollapseMode) return;
            DefaultCollapseMode = mode;
            if (mode == GridBox.Click)
                foreach (var box in Boxes.Where(item => item.DisplayMode == GridBox.SystemDefault))
                    box.Collapsed = true;
        }

        internal void Validate()
        {
            if (Schema != 1 || Boxes == null || Boxes.Count > MaximumBoxes || Layouts == null || Layouts.Count > 64 ||
                (DefaultCollapseMode != GridBox.Smart && DefaultCollapseMode != GridBox.Click && DefaultCollapseMode != GridBox.Expanded) ||
                (CapsuleBar != null && CapsuleBar != "Horizontal" && CapsuleBar != "Vertical") ||
                CapsuleSpacing < 0 || CapsuleSpacing > 32)
                throw new InvalidDataException("格子备份的版本或结构无效。");
            if (StackRules == null || StackRules.Count > 64 ||
                StackRules.Any(rule => rule == null || !GoodId(rule.Id) || string.IsNullOrWhiteSpace(rule.Name) ||
                    rule.Name.Length > 64 || rule.Extensions == null || rule.Extensions.Count == 0 || rule.Extensions.Count > 64 ||
                    rule.Extensions.Any(ext => string.IsNullOrEmpty(ext) || !Regex.IsMatch(ext, "^[a-z0-9_+-]{1,24}$"))) ||
                StackRules.Select(rule => rule.Id).Distinct().Count() != StackRules.Count)
                throw new InvalidDataException("自定义堆栈规则无效。");
            if (Preferences == null || Preferences.Count > GridPreferences.Rows.Length ||
                Preferences.Any(item => !GridPreferences.Accepts(item.Key, item.Value)) ||
                (NewWidgetMonitor != null && (NewWidgetMonitor.Length == 0 || NewWidgetMonitor.Length > 256)))
                throw new InvalidDataException("桌面格子选项包含无效的名称或设置值。");
            var groups = new HashSet<string>(StringComparer.Ordinal);
            var tabs = new HashSet<string>(StringComparer.Ordinal);
            var items = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            bool hasSearch = false;
            foreach (var box in Boxes)
            {
                if (box == null || !GoodId(box.Id) || !groups.Add(box.Id) || box.Tabs == null ||
                    box.Tabs.Count == 0 || box.Tabs.Count > MaximumTabsPerBox || box.Opacity < 35 || box.Opacity > 100 ||
                    box.Color == null || !Regex.IsMatch(box.Color, "^#[a-fA-F0-9]{6}$") ||
                    (box.CollapseMode != null && !GridBox.CollapseModes.Contains(box.CollapseMode)) ||
                    !GridBox.IsExpansionDirection(box.ExpansionDirection) ||
                    !GridBox.IsCapsuleWidth(box.CapsuleWidth) ||
                    (box.GroupNavigation != null && box.GroupNavigation != "Tabs" && box.GroupNavigation != "Stack") ||
                    (box.GroupTitleDisplay != null && box.GroupTitleDisplay != "IconAndText" &&
                        box.GroupTitleDisplay != "IconOnly" && box.GroupTitleDisplay != "TextOnly"))
                    throw new InvalidDataException("格子外观或分组无效。");
                if (box.BoundMonitor != null && (box.BoundMonitor.Length == 0 || box.BoundMonitor.Length > 256))
                    throw new InvalidDataException("绑定的显示器无效。");
                foreach (var tab in box.Tabs)
                {
                    if (tab == null || !GoodId(tab.Id) || !tabs.Add(tab.Id) || string.IsNullOrWhiteSpace(tab.Name) ||
                        tab.Name.Length > 64 || tab.Items == null || tab.Items.Count > 4096 ||
                        (tab.Folder != null && !References.IsLocalPath(tab.Folder)) ||
                        (tab.Rules != null && tab.Rules.Length > 512) ||
                        !GridTab.SortModes.Contains(tab.Sort) ||
                        (tab.IconSize.HasValue && (double.IsNaN(tab.IconSize.Value) || tab.IconSize.Value < 24 || tab.IconSize.Value > 56)) ||
                        !ValidMetadata(tab.StackSettings, StackKeys, 262144) ||
                        !ValidMetadata(tab.Artwork, ArtworkKeys, 128) ||
                        (tab.FolderOpen != null && tab.FolderOpen != "Explorer" && tab.FolderOpen != "Embedded"))
                        throw new InvalidDataException("格子成员、文件夹或排序设置无效。");
                    if (tab.Search)
                    {
                        if (hasSearch || tab.Folder != null || tab.Items.Count != 0 || !string.IsNullOrEmpty(tab.Rules))
                            throw new InvalidDataException("只允许一个搜索格子，且不能包含文件或归类规则。");
                        hasSearch = true;
                    }
                    foreach (string item in tab.Items)
                        if (!References.IsLocalPath(item) || !items.Add(item))
                            throw new InvalidDataException("格子备份包含无效或重复的项目。");
                }
                if (!box.Tabs.Any(tab => tab.Id == box.Active))
                    box.Active = box.Tabs[0].Id;
            }
            if (CapsuleOrder == null || CapsuleOrder.Count > groups.Count ||
                CapsuleOrder.Any(id => !groups.Contains(id)) || CapsuleOrder.Distinct().Count() != CapsuleOrder.Count)
                throw new InvalidDataException("胶囊栏顺序包含无效或重复的格子。");
            foreach (var profile in Layouts)
            {
                if (profile.Key.Length > 192 || profile.Value == null || profile.Value.Count > 64)
                    throw new InvalidDataException("显示器布局无效。");
                foreach (var item in profile.Value)
                {
                    var pos = item.Value;
                    if (!groups.Contains(item.Key) || pos == null || string.IsNullOrEmpty(pos.Monitor) ||
                        pos.Monitor.Length > 256 || !ValidFraction(pos.X) || !ValidFraction(pos.Y) ||
                        pos.Width < 144 || pos.Width > 10000 || pos.Height < 80 || pos.Height > 10000)
                        throw new InvalidDataException("格子位置或大小无效。");
                }
            }
            if (EverythingCli != null && (!References.IsLocalPath(EverythingCli) ||
                !string.Equals(Path.GetFileName(EverythingCli), "es.exe", StringComparison.OrdinalIgnoreCase)))
                throw new InvalidDataException("Everything 命令行路径无效。");
        }

        private static bool GoodId(string id)
        {
            Guid value;
            return id != null && Guid.TryParseExact(id, "N", out value);
        }

        internal static readonly string[] StackKeys = { "FileStacksEnabled", "FileStackGroupBy", "FileStackThreshold",
            "FileStackOrderBy", "FileStackOpenMode", "FileStackDisabledGroups", "FileStackNameOverrides",
            "FileStackGroupOrder", "FileStackMemberOverrides" };
        internal static readonly string[] ArtworkKeys = { "TitleIconEmoji", "TitleIconImage",
            "BackgroundImage", "BackgroundFit", "BackgroundDim", "BackgroundColor",
            "WidgetBorderMode", "ChromeMode", "WidgetForegroundMode", "WidgetForegroundColor" };

        private static bool ValidMetadata(Dictionary<string, string> values, string[] keys, int limit)
        {
            return values != null && values.Count <= keys.Length &&
                values.All(pair => keys.Contains(pair.Key) && pair.Value != null && pair.Value.Length <= limit);
        }

        private static bool ValidFraction(double value)
        {
            return !double.IsNaN(value) && !double.IsInfinity(value) && value >= 0 && value <= 1;
        }

        internal GridBox Add(string name, string folder)
        {
            var tab = new GridTab { Name = name, Folder = folder };
            var box = new GridBox { Active = tab.Id, Tabs = new List<GridTab> { tab } };
            Boxes.Add(box);
            return box;
        }

        internal void RemoveBox(string id)
        {
            Boxes.RemoveAll(box => box.Id == id);
            CapsuleOrder.Remove(id);
            foreach (var map in Layouts.Values)
                map.Remove(id);
        }

        internal void Attach(string tabId, IEnumerable<string> references, string before = null, string[] displayOrder = null)
        {
            var target = Tabs().Single(tab => tab.Id == tabId);
            if (!target.AcceptsReferences)
                return;
            var items = references.Where(References.IsLocalPath).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
            if (items.Contains(before, StringComparer.OrdinalIgnoreCase))
                return;
            if (displayOrder != null)
            {
                var existing = new HashSet<string>(target.Items, StringComparer.OrdinalIgnoreCase);
                if (displayOrder.Length > existing.Count || displayOrder.Any(path => !existing.Remove(path)) ||
                    (before != null && !displayOrder.Contains(before, StringComparer.OrdinalIgnoreCase)))
                    throw new InvalidOperationException("格子显示顺序已变更，请重新拖动。");
                // 自动排序下按可见顺序移动多选项，保留暂时缺失的文件引用。
                var moving = new HashSet<string>(items, StringComparer.OrdinalIgnoreCase);
                items = displayOrder.Where(moving.Contains).Concat(items).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
                target.Items = displayOrder.Concat(target.Items.Where(existing.Contains)).ToList();
                target.ChangeSort("manual");
                target.StackSettings.Remove("FileStackGroupOrder");
            }
            Release(items);
            int index = target.Items.FindIndex(item => References.Equal(item, before));
            target.Items.InsertRange(index < 0 ? target.Items.Count : index, items);
        }

        internal void Release(IEnumerable<string> references)
        {
            var ids = new HashSet<string>(references, StringComparer.OrdinalIgnoreCase);
            foreach (var tab in Tabs())
                tab.Items.RemoveAll(ids.Contains);
        }

        internal bool InCapsuleBar(GridBox box)
        {
            return CapsuleBar != null && !box.Hidden && !box.LocksPosition &&
                (box.DisplayMode == GridBox.SystemDefault ? DefaultCollapseMode : box.DisplayMode) != GridBox.Expanded;
        }

        // 胶囊顺序与格子创建顺序分开，避免重排胶囊改变自动整理规则的优先级。
        internal void OrderCapsules(string[] ids)
        {
            if (ids == null || ids.Length < 2 || ids.Length > Boxes.Count || ids.Distinct().Count() != ids.Length ||
                ids.Any(id => !Boxes.Any(box => box.Id == id && InCapsuleBar(box))))
                throw new InvalidOperationException("胶囊栏成员已改变，请重新调整顺序。");
            var merged = CapsuleOrder.Concat(ids).Distinct().ToList();
            int index = 0;
            for (int i = 0; i < merged.Count; i++)
                if (ids.Contains(merged[i])) merged[i] = ids[index++];
            CapsuleOrder = merged;
        }

        internal void MoveTab(string boxId, string tabId, string destination)
        {
            var from = Boxes.Single(box => box.Id == boxId);
            var tab = from.Tabs.Single(item => item.Id == tabId);
            from.Tabs.Remove(tab);
            GridBox target;
            if (destination == null)
            {
                target = new GridBox();
                Boxes.Add(target);
            }
            else
                target = Boxes.Single(box => box.Id == destination);
            target.Tabs.Add(tab);
            target.Active = tabId;
            if (from.Tabs.Count == 0)
                RemoveBox(from.Id);
        }

        internal void MergeBoxes(string source, string destination)
        {
            var from = Boxes.Single(box => box.Id == source);
            var target = Boxes.SingleOrDefault(box => box.Id == destination && box.Id != source);
            if (target == null || from.Tabs.Count + target.Tabs.Count > MaximumTabsPerBox)
                throw new InvalidOperationException("无法合并这两个格子。");
            target.Tabs.AddRange(from.Tabs);
            RemoveBox(source);
        }

        internal void RemoveTab(string boxId, string tabId)
        {
            var box = Boxes.SingleOrDefault(item => item.Id == boxId);
            if (box == null || box.Tabs.RemoveAll(tab => tab.Id == tabId) != 1)
                throw new InvalidOperationException("格子或标签已不存在。");
            if (box.Tabs.Count == 0) RemoveBox(boxId);
        }

        internal void Dissolve(GridBox box)
        {
            if (box.Tabs.Count < 2)
                throw new InvalidOperationException("格子已不在分组中。");
            if (Boxes.Count + box.Tabs.Count - 1 > MaximumBoxes)
                throw new InvalidOperationException("解散后将超过 " + MaximumBoxes + " 个格子的上限。");

            // 活动标签沿用原格子的各屏布局，按原标签顺序插入，保持归类规则优先级。
            int index = Boxes.IndexOf(box);
            var tabs = box.Tabs;
            box.Tabs = new List<GridTab> { box.Current() };
            foreach (var member in tabs)
            {
                if (member.Id != box.Active)
                    Boxes.Insert(index, box.SplitOff(member));
                index++;
            }
        }

        internal void ReorderTab(string boxId, string source, string target, string[] expectedTabs)
        {
            var tabs = Boxes.Single(box => box.Id == boxId).Tabs;
            if (expectedTabs != null && !tabs.Select(tab => tab.Id).SequenceEqual(expectedTabs))
                throw new InvalidOperationException("标签顺序已变更，请重新操作。");
            int from = tabs.FindIndex(tab => tab.Id == source);
            int to = tabs.FindIndex(tab => tab.Id == target);
            if (from < 0 || to < 0 || from == to)
                throw new InvalidOperationException("无法调整标签顺序。");
            var item = tabs[from];
            tabs.RemoveAt(from);
            tabs.Insert(to, item);
        }

        // 主屏位置沿用原布局格式。独立键只取决于这块屏幕，不含副屏、工作区或缩放。
        private static string PrimaryKey(string monitor)
        {
            using (var hash = SHA256.Create())
                return "primary:" + Convert.ToBase64String(hash.ComputeHash(Encoding.UTF8.GetBytes(monitor)));
        }

        internal Dictionary<string, GridPosition> PrimaryPositions(string monitor)
        {
            Dictionary<string, GridPosition> positions;
            if (Layouts.TryGetValue(PrimaryKey(monitor), out positions)) return positions;

            // 旧版只按整套屏幕保存。先选主屏记录最完整的一套，再补缺少的格子。
            // 同样完整时固定顺序，避免换副屏时切换来源。只读预览和热插拔不写入布局。
            positions = new Dictionary<string, GridPosition>();
            foreach (var profile in Layouts.OrderByDescending(pair => pair.Value.Values.Count(pos => pos.Monitor == monitor))
                .ThenBy(pair => pair.Key, StringComparer.Ordinal))
                foreach (var item in profile.Value)
                    if (item.Value.Monitor == monitor && !positions.ContainsKey(item.Key))
                        positions.Add(item.Key, item.Value);
            return positions;
        }

        internal GridPosition Position(string topology, string box, IEnumerable<string> screens,
            Dictionary<string, GridPosition> primary = null)
        {
            Dictionary<string, GridPosition> profile;
            GridPosition result = null, shared;
            if (Layouts.TryGetValue(topology, out profile)) profile.TryGetValue(box, out result);
            // 当前组合中明确放在副屏上的格子仍回到副屏。
            if (primary != null && primary.TryGetValue(box, out shared) &&
                (result == null || result.Monitor == shared.Monitor))
                return shared;
            if (result != null)
                return result;

            // 暂无当前组合的布局时找一个仍连接的屏幕，避免覆盖拔屏前的位置。
            var screenIds = new HashSet<string>(screens, StringComparer.Ordinal);
            return Layouts.OrderBy(entry => entry.Key, StringComparer.Ordinal)
                .Select(entry => entry.Value.TryGetValue(box, out result) ? result : null)
                .FirstOrDefault(position => position != null && screenIds.Contains(position.Monitor));
        }

        internal void Place(string topology, string box, GridPosition position, string primary = null)
        {
            // 首次手动移到副屏时也保留原主屏位置，拔屏后可直接恢复。
            string key = primary == null ? null : PrimaryKey(primary);
            if (key != null)
            {
                var shared = PrimaryPositions(primary);
                if (position.Monitor == primary) shared[box] = position;
                if (shared.Count != 0) Layouts[key] = shared;
            }
            Dictionary<string, GridPosition> profile;
            if (!Layouts.TryGetValue(topology, out profile))
                Layouts[topology] = profile = new Dictionary<string, GridPosition>();
            profile[box] = position;
            while (Layouts.Count > 64)
                Layouts.Remove(Layouts.Keys.Where(id => id != key && id != topology)
                    .OrderBy(id => id.StartsWith("primary:", StringComparison.Ordinal))
                    .ThenBy(id => id, StringComparer.Ordinal).First());
        }

        internal static bool Matches(GridTab tab, string name)
        {
            return Patterns(tab.Rules).Any(rule => MatchName(rule, name));
        }

        internal static string[] Patterns(string rules)
        {
            return (rules ?? "").Split(';', '；').Select(value => value.Trim())
                .Where(value => value.Length > 0).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
        }

        // 只支持文件名通配符。记住最近一个星号，避免多段通配符引发正则回溯和超时。
        internal static bool MatchName(string rule, string name)
        {
            int i = 0, j = 0, star = -1, retry = 0;
            while (i < name.Length)
            {
                if (j < rule.Length && rule[j] == '*') { star = j++; retry = i; }
                else if (j < rule.Length && (rule[j] == '?' ||
                    char.ToUpperInvariant(rule[j]) == char.ToUpperInvariant(name[i]))) { i++; j++; }
                else if (star >= 0) { j = star + 1; i = ++retry; }
                else return false;
            }
            while (j < rule.Length && rule[j] == '*') j++;
            return j == rule.Length;
        }
    }

    internal sealed class GridBackupInfo
    {
        public string Id, Time;
        public int Count;
        public bool Invalid;
        internal string File;
    }

    internal sealed class GridStore
    {
        private readonly string path;
        private readonly string snapshot;
        private GridState undo;
        private string damagedStamp;
        internal GridState State { get; private set; }
        internal bool CanUndo { get { return undo != null; } }
        internal bool NeedsRecovery { get; private set; }
        internal string RecoveryBlocked { get; private set; }
        internal GridBackupInfo RecoveryBackup { get; private set; }
        internal GridBackupInfo RecoverySnapshot { get; private set; }

        internal GridStore(string root)
        {
            Directory.CreateDirectory(root);
            path = Path.Combine(root, "layout.json");
            snapshot = Path.Combine(root, "layout.snapshot.json");
            Load();
        }

        private static string Stamp(string file)
        {
            return File.Exists(file) ? File.GetLastWriteTimeUtc(file).ToString("o") : null;
        }

        private static GridState CheckedLayout(string file)
        {
            string ignored;
            return CheckedLayout(file, out ignored);
        }

        private static GridState CheckedLayout(string file, out string blocked, Action<string> capture = null)
        {
            blocked = null;
            try
            {
                var state = LocalJson.Read<GridState>(file, false, capture);
                if (state != null && state.Schema != 1)
                {
                    blocked = "当前版本不支持这份布局，请使用与布局匹配的 SoulDesk 版本。";
                    return null;
                }
                if (state != null) state.Validate();
                return state;
            }
            catch (FileNotFoundException) { return null; }
            catch (InvalidDataException) { return null; }
            catch (ArgumentException) { return null; }
            catch (InvalidOperationException) { return null; }
            catch (InvalidCastException) { return null; }
            catch (FormatException) { return null; }
            catch (OverflowException) { return null; }
            catch (IOException) { blocked = "布局暂时无法读取，请解除文件占用后重新读取。"; }
            catch (UnauthorizedAccessException) { blocked = "无法访问布局，请检查文件权限后重新读取。"; }
            return null;
        }

        private void Load()
        {
            string backup = path + ".bak";
            damagedStamp = Stamp(path);
            string blocked;
            var current = CheckedLayout(path, out blocked);
            // 主文件丢失但仍有备份时沿用损坏恢复入口，不能默默启用旧的整理和搜索授权。
            if (current == null && blocked == null && damagedStamp == null && !NeedsRecovery &&
                !File.Exists(backup) && !File.Exists(snapshot) && !BackupSlots(10).Any(File.Exists))
                current = GridState.Empty();
            NeedsRecovery = current == null;
            RecoveryBlocked = blocked;
            // 损坏时只向主设置提供恢复选项，空模型不得覆盖磁盘上任何一份布局。
            State = current ?? GridState.Empty();
            RecoveryBackup = NeedsRecovery && blocked == null ? BackupInfo(backup) : null;
            RecoverySnapshot = NeedsRecovery && blocked == null ? BackupInfo(snapshot) : null;
        }

        internal void Recover(string action, string expected)
        {
            if (!NeedsRecovery) throw new InvalidOperationException("当前布局无需修复。");
            if (action == "layout-reload") { Load(); return; }
            bool useBackup = action == "layout-recover-backup";
            bool timed = action == "layout-recover-timed";
            if (!useBackup && action != "layout-recover-snapshot" && !timed)
                throw new InvalidOperationException("请选择有效的恢复来源。");
            var source = useBackup ? RecoveryBackup : RecoverySnapshot;
            string blocked;
            if (expected == null || (!timed && (source == null || expected != source.Id)) || damagedStamp != Stamp(path) ||
                CheckedLayout(path, out blocked) != null || blocked != null)
                throw new InvalidOperationException("布局或备份已变化，请刷新后再确认。");
            var next = timed ? ReadTimed(expected) : ReadConfirmed(source.File, expected);
            // 主布局已无法提供可信的整理和搜索选择。恢复后由用户自行重新开启。
            next.AutoSort = next.IncludePublic = next.SearchIndexed = false;
            next.EverythingCli = null;
            LocalJson.Write(path, next, path + ".damaged-" + GridState.NewId());
            State = next;
            NeedsRecovery = false;
            RecoveryBackup = RecoverySnapshot = null;
        }

        private void RequireLayout()
        {
            if (NeedsRecovery) throw new InvalidOperationException("请先在 SoulDesk 设置中恢复格子布局。");
        }

        internal static GridState ReadLayout(string source)
        {
            var state = LocalJson.Read<GridState>(source);
            if (state == null)
                throw new InvalidDataException("格子备份没有布局。");
            state.Validate();
            return state;
        }

        internal void Change(Action<GridState> edit, bool remember = false)
        {
            var next = LocalJson.Copy(State);
            edit(next);
            Save(next, remember);
        }

        internal void Save(GridState next, bool remember)
        {
            RequireLayout();
            next.Validate();
            LocalJson.Write(path, next, path + ".bak");
            if (remember)
                undo = State;
            else if (undo != null && undo != next)
            {
                // 布局操作之后独立修改的全局选项不随布局撤销。未改的外观仍可随快照还原。
                foreach (var item in next.Preferences)
                {
                    string prior;
                    if (!State.Preferences.TryGetValue(item.Key, out prior) || prior != item.Value)
                        undo.Preferences[item.Key] = item.Value;
                }
                foreach (string removed in State.Preferences.Keys.Except(next.Preferences.Keys))
                    undo.Preferences.Remove(removed);
                if (State.CoordinatedMove != next.CoordinatedMove) undo.CoordinatedMove = next.CoordinatedMove;
                if (State.NewWidgetMonitor != next.NewWidgetMonitor) undo.NewWidgetMonitor = next.NewWidgetMonitor;
                if (State.DefaultCollapseMode != next.DefaultCollapseMode) undo.SetDefaultCollapseMode(next.DefaultCollapseMode);
                if (State.CapsuleBar != next.CapsuleBar) undo.CapsuleBar = next.CapsuleBar;
                if (State.CapsuleSpacing != next.CapsuleSpacing) undo.CapsuleSpacing = next.CapsuleSpacing;
            }
            State = next;
        }

        internal bool Undo()
        {
            if (undo == null)
                return false;
            KeepSources(undo);
            Save(undo, false);
            undo = null;
            return true;
        }

        internal void Export(string destination)
        {
            RequireLayout();
            LocalJson.Write(destination, State);
        }

        // 用户手动保留的一份快照与每次写入轮换的 .bak 分开，不接收外部路径。
        internal GridBackupInfo Snapshot { get { return BackupInfo(snapshot, true); } }

        internal void SaveSnapshot(string expected)
        {
            RequireLayout();
            var current = Snapshot;
            if (current == null ? expected != null || File.Exists(snapshot) : current.Id == null || current.Id != expected)
                throw new InvalidOperationException("快照已变化或无法核对，请刷新后再保存。");
            State.Validate();
            // 首次启动时空布局只存在于内存。先保存主文件，避免重启时把单独的快照误判成布局丢失。
            if (!File.Exists(path)) LocalJson.Write(path, State);
            Export(snapshot);
        }

        internal void RestoreSnapshot(string expected)
        {
            ApplyLayout(ReadConfirmed(snapshot, expected));
        }

        // 只轮换本应用的有限槽位。调小份数时不清理已有快照，也不接收来自界面的文件路径。
        private IEnumerable<string> BackupSlots(int count)
        {
            return Enumerable.Range(1, count).Select(i => path + ".auto-" + i + ".json");
        }

        internal GridBackupInfo[] AutomaticBackups()
        {
            return BackupSlots(10).Where(File.Exists).Select(file => BackupInfo(file)).Where(item => item != null)
                .OrderByDescending(item => item.Time, StringComparer.Ordinal).ToArray();
        }

        private static GridBackupInfo BackupInfo(string file, bool includeInvalid = false)
        {
            GridBackupInfo info;
            var saved = ReadSlot(file, out info);
            return saved != null || includeInvalid ? info : null;
        }

        private static GridState ReadSlot(string file, out GridBackupInfo info)
        {
            info = null;
            string time = Stamp(file), blocked, digest = null;
            if (time == null) return null;
            // 确认时核对同一次读取的内容，防止旧槽位在相同写入时间下已被替换。
            var saved = CheckedLayout(file, out blocked, text =>
            {
                using (var sha = SHA256.Create())
                    digest = Convert.ToBase64String(sha.ComputeHash(Encoding.UTF8.GetBytes(text)));
            });
            if (Stamp(file) != time) return null;
            info = new GridBackupInfo { File = file, Time = time, Invalid = saved == null,
                Id = digest == null ? null : Path.GetFileName(file) + "|" + time + "|" + digest,
                Count = saved == null ? 0 : saved.Boxes.Count };
            return saved;
        }

        private static GridState ReadConfirmed(string file, string id)
        {
            GridBackupInfo info;
            var saved = ReadSlot(file, out info);
            if (id == null || info == null || info.Id != id)
                throw new InvalidOperationException("布局备份已变化，请重新读取后再确认。");
            if (saved == null) throw new InvalidDataException("无法校验备份，原布局已保留。");
            return saved;
        }

        private GridState ReadTimed(string id)
        {
            string file = BackupSlots(10).FirstOrDefault(slot => id != null &&
                id.StartsWith(Path.GetFileName(slot) + "|", StringComparison.Ordinal));
            if (file == null) throw new InvalidOperationException("找不到对应的定时快照。");
            return ReadConfirmed(file, id);
        }

        internal void RestoreTimed(string id)
        {
            ApplyLayout(ReadTimed(id));
        }

        internal bool BackupIfDue(GridLocalOptions options, DateTime now)
        {
            if (NeedsRecovery || options.BackupHours == 0 || !File.Exists(path)) return false;
            var slots = BackupSlots(options.BackupCount).ToArray();
            var saved = slots.Where(File.Exists).OrderByDescending(File.GetLastWriteTimeUtc).ToArray();
            if (saved.Length > 0)
            {
                DateTime last = File.GetLastWriteTimeUtc(saved[0]);
                if (now - last < TimeSpan.FromHours(options.BackupHours) ||
                    last >= File.GetLastWriteTimeUtc(path)) return false;
            }
            string target = slots.FirstOrDefault(file => !File.Exists(file)) ?? saved.Last();
            if (File.Exists(target) && ((File.GetAttributes(target) & FileAttributes.ReparsePoint) != 0 ||
                CheckedLayout(target) == null))
                throw new InvalidDataException("定时快照文件不可覆盖，已保留原件。");
            // 只有主文件仍可完整读取时才能轮换，异常文件留给恢复流程处理。
            if (CheckedLayout(path) == null) throw new InvalidDataException("无法核实主布局，已暂停定时快照。");
            Export(target);
            return true;
        }

        internal void ApplyLayout(GridState next)
        {
            KeepSources(next);
            Save(next, true);
        }

        // 不能通过恢复或撤销历史布局重新启用自动整理、扩大扫描范围或替换检索程序。
        private void KeepSources(GridState next)
        {
            next.AutoSort = State.AutoSort;
            next.IncludePublic = State.IncludePublic;
            next.SearchIndexed = State.SearchIndexed;
            next.EverythingCli = State.EverythingCli;
        }
    }

    internal static class References
    {
        internal static bool Equal(string a, string b) { return StringComparer.OrdinalIgnoreCase.Equals(a, b); }

        // 与 WinUI 的 FileService.ShouldDisplayEntry 一致。仅在添加时检查，旧引用始终可以移出。
        internal static bool Displayable(string path, FileAttributes attributes)
        {
            return (attributes & FileAttributes.Hidden) == 0 && !Equal(Path.GetFileName(path), "desktop.ini");
        }

        internal static bool Displayable(string path)
        {
            if (!IsLocalPath(path)) return false;
            try { return Displayable(path, File.GetAttributes(path)); }
            catch (IOException) { return false; }
            catch (UnauthorizedAccessException) { return false; }
        }

        internal const string Unavailable = "所选项目包含隐藏文件、desktop.ini 或无法访问的路径，未添加任何项目。";

        internal static bool IsLocalPath(string value)
        {
            return value != null && value.Length < 2048 && value.Length > 3 &&
                char.IsLetter(value[0]) && value[1] == ':' && value[2] == '\\' &&
                value.IndexOfAny(Path.GetInvalidPathChars()) < 0 && value.IndexOf(':', 2) < 0;
        }

    }

    internal sealed class DesktopItem
    {
        internal string Id;
        internal string Name;
        internal Rectangle NativeBounds;
        internal Point ShellCenter;
        internal bool Shared;

        internal static DesktopItem FromPath(string path)
        {
            return new DesktopItem { Id = path, Name = Path.GetFileName(path) };
        }
    }
}
