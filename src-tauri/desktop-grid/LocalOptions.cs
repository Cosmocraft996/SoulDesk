using System;
using System.IO;
using System.Linq;
using System.Windows.Forms;

namespace SoulDesk.DesktopGrid
{
    // 宿主启动时也会读取此布尔值。独立保存，紧急恢复无需加载布局或覆盖其余本机设置。
    internal static class GridActivation
    {
        internal static bool Saved(string root)
        {
            // 与宿主使用同一格式，拒绝字符串、尾随内容和非布尔值。异常时不主动接管桌面。
            string path = Path.Combine(root, "enabled.json");
            if (!File.Exists(path)) return false;
            try
            {
                using (var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
                    return file.Length == 4 && file.ReadByte() == 't' && file.ReadByte() == 'r' &&
                        file.ReadByte() == 'u' && file.ReadByte() == 'e';
            }
            catch (IOException) { return false; }
            catch (UnauthorizedAccessException) { return false; }
        }

        internal static bool ShouldResume(string root, bool isolated, bool canEnable)
        {
            return !isolated && canEnable && Saved(root);
        }

        internal static void Save(string root, bool enabled)
        {
            LocalJson.Write(Path.Combine(root, "enabled.json"), enabled);
        }
    }

    // 本机快捷键和隐私选项单独保存，导入布局、撤销和恢复快照均不改变它们。
    public sealed class GridLocalOptions
    {
        public string SearchShortcut = "Ctrl+Alt+F", VisibilityShortcut = "";
        public string SearchCategory = "all", OfflineDisplay = "move";
        public string SkipPatterns = "";
        public int SearchLimit = 100, BackupHours, BackupCount = 3;
        public bool RecentSearches;
        public bool SearchStartMenu = true, SearchFolders = true;

        internal static GridLocalOptions Load(string root)
        {
            var file = Path.Combine(root, "local-options.json");
            var value = LocalJson.TryRead<GridLocalOptions>(file);
            if (value != null && value.Valid()) return value;
            return new GridLocalOptions();
        }

        internal GridLocalOptions Change(string key, string value)
        {
            var next = (GridLocalOptions)MemberwiseClone();
            int number;
            bool flag;
            switch (key)
            {
                case "search-shortcut": next.SearchShortcut = value; break;
                case "visibility-shortcut": next.VisibilityShortcut = value; break;
                case "search-category": next.SearchCategory = value; break;
                case "offline-display": next.OfflineDisplay = value; break;
                case "skip-patterns": next.SkipPatterns = (value ?? "").Trim(); break;
                case "backup-hours":
                case "backup-count":
                case "search-limit":
                    if (!int.TryParse(value, out number)) throw new InvalidOperationException("请选择有效的数值。");
                    if (key == "backup-hours") next.BackupHours = number;
                    else if (key == "backup-count") next.BackupCount = number;
                    else next.SearchLimit = number;
                    break;
                case "recent-searches":
                case "search-start-menu":
                case "search-folders":
                    if (!bool.TryParse(value, out flag)) throw new InvalidOperationException("搜索开关无效。");
                    if (key == "recent-searches") next.RecentSearches = flag;
                    else if (key == "search-start-menu") next.SearchStartMenu = flag;
                    else next.SearchFolders = flag;
                    break;
                default: throw new InvalidOperationException("不支持此格子设置。");
            }
            if (!next.Valid()) throw new InvalidOperationException("选项无效，请检查快捷键格式和重复设置。");
            return next;
        }

        private bool Valid()
        {
            uint modifiers, key;
            return (SearchShortcut == "" || ParseShortcut(SearchShortcut, out modifiers, out key)) &&
                (VisibilityShortcut == "" || (VisibilityShortcut != SearchShortcut &&
                    ParseShortcut(VisibilityShortcut, out modifiers, out key))) &&
                SkipPatterns != null && SkipPatterns.Length <= 512 && !SkipPatterns.Any(char.IsControl) &&
                new[] { "all", "app", "folder", "file" }.Contains(SearchCategory) &&
                (OfflineDisplay == "move" || OfflineDisplay == "collapse") &&
                (SearchLimit == 30 || SearchLimit == 100 || SearchLimit == 200) &&
                (BackupHours == 0 || BackupHours == 1 || BackupHours == 6 || BackupHours == 24) &&
                (BackupCount == 3 || BackupCount == 5 || BackupCount == 10);
        }

        internal static bool ParseShortcut(string shortcut, out uint modifiers, out uint key)
        {
            modifiers = 0x4000; // MOD_NOREPEAT，按住时只触发一次。
            key = 0;
            if (string.IsNullOrEmpty(shortcut) || shortcut.Length > 24) return false;
            if (shortcut == "Alt+F4" || shortcut == "Ctrl+F4" || shortcut == "Shift+F10") return false;
            int last = shortcut.LastIndexOf('+');
            string name = shortcut.Substring(last + 1);
            switch (shortcut.Substring(0, last + 1))
            {
                case "": break;
                case "Ctrl+": modifiers |= 2; break;
                case "Alt+": modifiers |= 1; break;
                case "Shift+": modifiers |= 4; break;
                case "Ctrl+Alt+": modifiers |= 3; break;
                case "Ctrl+Shift+": modifiers |= 6; break;
                case "Alt+Shift+": modifiers |= 5; break;
                case "Ctrl+Alt+Shift+": modifiers |= 7; break;
                default: return false;
            }
            if (name.Length == 1 && ((name[0] >= 'A' && name[0] <= 'Z') || (name[0] >= '0' && name[0] <= '9')))
            {
                if ((modifiers & 7) < 3 || (modifiers & 7) == 4) return false;
                key = name[0];
                return true;
            }
            int number;
            if (!name.StartsWith("F", StringComparison.Ordinal) || !int.TryParse(name.Substring(1), out number) ||
                number < 1 || number > 11 || name != "F" + number) return false;
            key = (uint)Keys.F1 + (uint)(number - 1);
            return true;
        }
    }
}
