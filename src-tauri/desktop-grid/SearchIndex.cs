using System;
using System.Collections.Generic;
using System.Data.OleDb;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Threading;

namespace SoulDesk.DesktopGrid
{
    internal static class SearchIndex
    {
        private static string[] programs;
        private static DateTime expires;

        private static string Category(string path)
        {
            if (!File.Exists(path)) return Directory.Exists(path) ? "folder" : null;
            switch (Path.GetExtension(path).ToLowerInvariant())
            {
                case ".lnk": case ".exe": case ".appref-ms": return "app";
                default: return "file";
            }
        }

        internal static SearchBatch Find(string query, string[] local, bool isolated, bool indexed, string everything,
            GridLocalOptions options = null, string category = "all", Action<SearchResult[]> progress = null,
            CancellationToken cancel = default(CancellationToken))
        {
            cancel.ThrowIfCancellationRequested();
            if (options == null) options = new GridLocalOptions();
            var result = new SearchBatch();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            int limit = options.SearchLimit;
            Action<IEnumerable<string>> add = paths =>
            {
                foreach (string path in paths)
                {
                    cancel.ThrowIfCancellationRequested();
                    if (!References.IsLocalPath(path) || !seen.Add(path)) continue;
                    string type = Category(path);
                    if (type != null && (category == "all" || type == category))
                        result.Items.Add(new SearchResult { Path = path, Kind = type });
                    if (result.Items.Count == limit) break;
                }
            };
            Func<string, bool> matches = path =>
            {
                cancel.ThrowIfCancellationRequested();
                return path.IndexOf(query, StringComparison.OrdinalIgnoreCase) >= 0;
            };
            add(local.Where(matches).OrderBy(path => Path.GetFileName(path).StartsWith(query,
                StringComparison.OrdinalIgnoreCase) ? 0 : 1));
            int firstCount = result.Items.Count;
            if (firstCount > 0 && progress != null) progress(result.Items.ToArray());
            cancel.ThrowIfCancellationRequested();
            if (options.SearchFolders && result.Items.Count < limit)
                add(local.Where(path => { cancel.ThrowIfCancellationRequested(); return Directory.Exists(path); })
                    .Take(20).SelectMany(path => ReadDirectory(path, cancel)).Where(matches));
            if (!isolated && options.SearchStartMenu && result.Items.Count < limit && (category == "app" || category == "all"))
            {
                try
                {
                    if (programs == null || DateTime.UtcNow >= expires)
                    {
                        var menu = new[] { Environment.SpecialFolder.Programs, Environment.SpecialFolder.CommonPrograms }
                            .Select(Environment.GetFolderPath).Where(Directory.Exists).SelectMany(root => StartMenu(root, cancel)).ToArray();
                        programs = menu;
                        expires = DateTime.UtcNow.AddMinutes(1);
                    }
                    add(programs.Where(matches));
                }
                catch (IOException) { result.Note = "部分开始菜单项目不可用"; }
                catch (UnauthorizedAccessException) { result.Note = "部分开始菜单项目不可用"; }
            }
            cancel.ThrowIfCancellationRequested();
            if (isolated || result.Items.Count >= limit) return result;
            if (result.Items.Count > firstCount && progress != null && (indexed || everything != null))
                progress(result.Items.ToArray());
            cancel.ThrowIfCancellationRequested();
            int localCount = result.Items.Count;
            if (everything != null)
            {
                try { add(Everything(everything, query, limit, cancel)); }
                catch (OperationCanceledException) { throw; }
                catch (Exception) { result.Note = "Everything 不可用"; }
            }
            cancel.ThrowIfCancellationRequested();
            if (indexed && result.Items.Count == localCount && result.Items.Count < limit)
            {
                try { add(Windows(query, limit, cancel)); }
                catch (OperationCanceledException) { throw; }
                catch (Exception) { result.Note = "索引不可用，已保留本地结果"; }
            }
            return result;
        }

        private static IEnumerable<string> ReadDirectory(string folder, CancellationToken cancel)
        {
            cancel.ThrowIfCancellationRequested();
            try
            {
                var entries = new List<string>();
                foreach (string path in Directory.EnumerateFileSystemEntries(folder).Take(400))
                {
                    cancel.ThrowIfCancellationRequested();
                    entries.Add(path);
                }
                return entries;
            }
            catch (IOException) { return new string[0]; }
            catch (UnauthorizedAccessException) { return new string[0]; }
        }

        private static IEnumerable<string> StartMenu(string root, CancellationToken cancel)
        {
            var pending = new Queue<string>();
            pending.Enqueue(root);
            int visited = 0;
            while (pending.Count != 0 && visited++ < 120)
                foreach (string path in ReadDirectory(pending.Dequeue(), cancel))
                {
                    cancel.ThrowIfCancellationRequested();
                    if (Directory.Exists(path))
                    {
                        if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) == 0)
                            pending.Enqueue(path);
                    }
                    else if (path.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase))
                        yield return path;
                }
        }

        private static List<string> Windows(string query, int limit, CancellationToken cancel)
        {
            string escaped = query.Replace("'", "''").Replace("[", "[[]").Replace("%", "[%]").Replace("_", "[_]");
            var result = new List<string>();
            using (var connection = new OleDbConnection("Provider=Search.CollatorDSO;Extended Properties='Application=Windows';"))
            {
                connection.Open();
                cancel.ThrowIfCancellationRequested();
                using (var command = connection.CreateCommand())
                {
                    command.CommandTimeout = 4;
                    command.CommandText = "SELECT TOP " + limit + " System.ItemPathDisplay FROM SYSTEMINDEX WHERE System.ItemNameDisplay LIKE '%" +
                        escaped + "%' OR System.ItemPathDisplay LIKE '%" + escaped + "%'";
                    using (var rows = command.ExecuteReader())
                        while (rows.Read())
                        {
                            cancel.ThrowIfCancellationRequested();
                            if (rows.GetValue(0) is string) result.Add(rows.GetString(0));
                        }
                }
            }
            return result;
        }

        private static string[] Everything(string executable, string query, int limit, CancellationToken cancel)
        {
            if (!File.Exists(executable)) throw new FileNotFoundException();
            if (query.IndexOfAny(new[] { '"', '\r', '\n', '<', '>', '|', ':' }) >= 0 ||
                query.StartsWith("-") || query.StartsWith("/"))
                return new string[0];
            // ES 的控制台输出受系统代码页影响。文件导出保留 UTF-8 路径。
            string output = Path.Combine(Path.GetTempPath(), "SoulDesk-ES-" + Guid.NewGuid().ToString("N") + ".txt");
            try
            {
                string args = "-n " + limit + " -export-txt \"" + output + "\" \"" + query.Replace("\\", "\\\\") + "\"";
                using (var process = Process.Start(new ProcessStartInfo(executable, args)
                {
                    CreateNoWindow = true, UseShellExecute = false
                }))
                {
                    var timer = Stopwatch.StartNew();
                    while (!process.WaitForExit(100))
                    {
                        if (!cancel.IsCancellationRequested && timer.ElapsedMilliseconds < 2800) continue;
                        process.Kill();
                        process.WaitForExit(500);
                        cancel.ThrowIfCancellationRequested();
                        throw new TimeoutException();
                    }
                    if (process.ExitCode != 0)
                        throw new IOException();
                }
                return File.ReadLines(output, System.Text.Encoding.UTF8).Take(limit)
                    .Where(line => line.Length != 0).Select(line => line.Trim('"')).ToArray();
            }
            finally
            {
                try { File.Delete(output); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
            }
        }
    }
}
