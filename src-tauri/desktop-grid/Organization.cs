using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;

namespace SoulDesk.DesktopGrid
{
    internal static class DesktopCategories
    {
        internal static string For(string path)
        {
            if (Directory.Exists(path)) return "文件夹";
            switch (Path.GetExtension(path).ToLowerInvariant())
            {
                case ".lnk": case ".url": case ".appref-ms": return "快捷方式";
                case ".txt": case ".md": case ".pdf": case ".doc": case ".docx": case ".rtf":
                case ".xls": case ".xlsx": case ".ppt": case ".pptx": case ".csv": case ".wps":
                case ".et": case ".dps": case ".odt": case ".ods": case ".epub": return "文档";
                case ".jpg": case ".jpeg": case ".png": case ".gif": case ".bmp": case ".tif": case ".tiff":
                case ".svg": case ".webp": case ".ico": case ".heic": case ".avif": case ".psd": return "图片";
                case ".mp4": case ".mov": case ".wmv": case ".mkv": case ".avi": case ".webm":
                case ".mp3": case ".flac": case ".wav": case ".m4a": case ".aac": case ".ogg": return "音视频";
                case ".zip": case ".rar": case ".7z": case ".gz": case ".tar": case ".xz": case ".bz2": return "压缩包";
                case ".exe": case ".msi": case ".msix": case ".msixbundle": case ".appx": return "应用程序";
                default: return "其他文件";
            }
        }
    }

    public sealed class OrganizedItem
    {
        public string Id, Batch, Tab, Title, Source, Destination, Fingerprint, Status, Error;
        public bool Directory, Mapped, LayoutSynced;
        public DateTime Timestamp;
    }

    // 仅用于核对和撤回旧版搬移记录。新整理只更新布局中的引用。
    internal sealed class GridOrganization
    {
        private readonly string path;
        private readonly object gate = new object();

        internal GridOrganization(string root)
        {
            path = Path.Combine(root, "organization-history.json");
        }

        internal List<OrganizedItem> Read()
        {
            return File.Exists(path) ? LocalJson.Read<List<OrganizedItem>>(path) : new List<OrganizedItem>();
        }

        internal OrganizedItem Restore(string id)
        {
            lock (gate)
            {
                var history = Read();
                var item = history.SingleOrDefault(entry => entry.Id == id && entry.Status == "moved");
                if (item == null) throw new InvalidOperationException("整理记录已变更。");
                ValidateMove(item.Destination, item.Source);
                CheckPath(Path.GetDirectoryName(item.Source));
                if (Fingerprint(item.Destination, item.Directory) != item.Fingerprint)
                    throw new InvalidOperationException("搬移后的内容已修改，请在资源管理器手动处理。");
                item.Status = "restoring";
                item.LayoutSynced = false;
                item.Error = null;
                Save(history);
                Transfer(item, item.Destination, item.Source, "restored", "moved");
                Save(history);
                return item;
            }
        }

        internal void Recover()
        {
            lock (gate)
            {
                var history = Read();
                bool changed = false;
                foreach (var item in history.Where(entry => entry.Status == "moving" || entry.Status == "restoring"))
                {
                    try
                    {
                        bool source = Exists(item.Source), destination = Exists(item.Destination);
                        if (source == destination) continue;
                        string existing = source ? item.Source : item.Destination;
                        CheckPath(existing);
                        if (Fingerprint(existing, item.Directory) != item.Fingerprint) continue;
                        item.Status = destination ? "moved" : item.Status == "restoring" ? "restored" : "failed";
                        changed = true;
                    }
                    catch (Exception error) { if (!IsFileError(error)) throw; }
                }
                if (changed) Save(history);
            }
        }

        internal void ClearFinished()
        {
            lock (gate)
            {
                var history = Read();
                history.RemoveAll(item => item.Status == "failed" || item.Status == "restored");
                Save(history);
            }
        }

        internal void MarkLayoutSynced(IEnumerable<OrganizedItem> items)
        {
            var ids = new HashSet<string>(items.Select(item => item.Id), StringComparer.Ordinal);
            if (ids.Count == 0) return;
            lock (gate)
            {
                var history = Read();
                foreach (var item in history.Where(item => ids.Contains(item.Id))) item.LayoutSynced = true;
                Save(history);
            }
        }

        private void Save(List<OrganizedItem> history) { LocalJson.Write(path, history); }

        private static void Transfer(OrganizedItem item, string origin, string target, string success, string failure)
        {
            try
            {
                if (item.Directory) System.IO.Directory.Move(origin, target);
                else File.Move(origin, target);
                item.Status = success;
            }
            catch (Exception error)
            {
                if (!IsFileError(error)) throw;
                item.Status = failure;
                item.Error = error.Message;
            }
        }

        private static bool IsFileError(Exception error)
        {
            return error is IOException || error is UnauthorizedAccessException || error is InvalidOperationException ||
                error is ArgumentException || error is NotSupportedException;
        }

        private static bool Exists(string path) { return File.Exists(path) || System.IO.Directory.Exists(path); }

        private static void ValidateMove(string source, string target)
        {
            if (!References.IsLocalPath(source) || !References.IsLocalPath(target) ||
                !References.Equal(Path.GetFullPath(source), source) || !References.Equal(Path.GetFullPath(target), target) ||
                !References.Equal(Path.GetPathRoot(source), Path.GetPathRoot(target)))
                throw new InvalidOperationException("原文件搬移仅支持同一磁盘的本地路径。");
            if (!Exists(source) || Exists(target) ||
                target.StartsWith(source.TrimEnd('\\') + "\\", StringComparison.OrdinalIgnoreCase))
                throw new InvalidOperationException("源文件已变更，目标已存在，或目标在源目录内。");
            CheckPath(source);
        }

        private static void CheckPath(string path)
        {
            for (string current = path; !string.IsNullOrEmpty(current); current = Path.GetDirectoryName(current))
                if ((File.GetAttributes(current) & FileAttributes.ReparsePoint) != 0)
                    throw new InvalidOperationException("不能搬移重解析点或其下的项目。");
        }

        internal static string Fingerprint(string path, bool directory)
        {
            if (directory != System.IO.Directory.Exists(path))
                throw new InvalidOperationException("源项目类型已变更。");
            using (var algorithm = SHA256.Create())
            using (var input = new CryptoStream(Stream.Null, algorithm, CryptoStreamMode.Write))
            {
                var paths = new Stack<string>();
                paths.Push(path);
                while (paths.Count != 0)
                {
                    string current = paths.Pop();
                    var attributes = File.GetAttributes(current);
                    if ((attributes & FileAttributes.ReparsePoint) != 0)
                        throw new InvalidOperationException("不能搬移包含重解析点的目录。");
                    string relative = current.Substring(path.Length);
                    bool folder = (attributes & FileAttributes.Directory) != 0;
                    byte[] header = Encoding.UTF8.GetBytes((folder ? "D" : "F") + relative + "\0" +
                        (folder ? "" : new FileInfo(current).Length.ToString()) + "\0");
                    input.Write(header, 0, header.Length);
                    if (!folder)
                        using (var file = new FileStream(current, FileMode.Open, FileAccess.Read, FileShare.Read))
                            file.CopyTo(input);
                    else
                        foreach (string child in System.IO.Directory.EnumerateFileSystemEntries(current)
                            .OrderByDescending(item => item, StringComparer.Ordinal))
                            paths.Push(child);
                }
                input.FlushFinalBlock();
                return Convert.ToBase64String(algorithm.Hash);
            }
        }
    }
}
