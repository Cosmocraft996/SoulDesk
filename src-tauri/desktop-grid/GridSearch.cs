using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace SoulDesk.DesktopGrid
{
    internal sealed class GridSearch : Form
    {
        private readonly GridApplication app;
        private readonly TextBox query;
        private readonly ListBox results;
        private readonly Label status;
        private readonly System.Windows.Forms.Timer delay;
        private readonly FlowLayoutPanel categories;
        private readonly Button pin, reveal, copy, clearRecent;
        private readonly Font detailFont;
        private readonly SemaphoreSlim workers = new SemaphoreSlim(2);
        private CancellationTokenSource pending;
        private int generation;
        private string category;
        private string[] pins;
        private Color accent, secondary, selected;

        internal GridSearch(GridApplication app)
        {
            this.app = app;
            Text = "SoulDesk · 全局搜索";
            ClientSize = new Size(708, 480);
            MinimumSize = new Size(552, 296);
            StartPosition = FormStartPosition.CenterScreen;
            Font = GridLook.Font(11);
            detailFont = GridLook.Font(9);
            pins = app.PinnedResults();
            query = new TextBox { AccessibleName = "搜索文件或快捷方式", BorderStyle = BorderStyle.FixedSingle,
                Dock = DockStyle.Fill, MaxLength = 120 };
            var top = new Panel { Dock = DockStyle.Top, Height = 54, Padding = new Padding(16, 15, 16, 6) };
            top.Controls.Add(query);
            status = new Label { Dock = DockStyle.Bottom, Height = 34, AutoEllipsis = true,
                Padding = new Padding(16, 5, 10, 0), Font = detailFont };
            categories = new FlowLayoutPanel { Dock = DockStyle.Top, Height = 43,
                Padding = new Padding(12, 1, 4, 3), WrapContents = false };
            foreach (string key in new[] { "all", "app", "folder", "file", "pinned" })
            {
                var button = Chip(LabelFor(key), () => SelectCategory(key));
                button.Tag = key;
                categories.Controls.Add(button);
            }
            results = new ListBox { Dock = DockStyle.Fill, BorderStyle = BorderStyle.None, IntegralHeight = false,
                SelectionMode = SelectionMode.MultiExtended, DrawMode = DrawMode.OwnerDrawFixed, ItemHeight = 52,
                AccessibleName = "桌面搜索结果" };
            results.DrawItem += DrawItem;
            var body = new Panel { Dock = DockStyle.Fill, Padding = new Padding(16, 1, 16, 1) };
            body.Controls.Add(results);
            var actions = new FlowLayoutPanel { Dock = DockStyle.Bottom, Height = 44,
                Padding = new Padding(12, 5, 0, 2), WrapContents = false };
            pin = Chip("收藏", TogglePin);
            reveal = Chip("打开位置", Reveal);
            copy = Chip("复制路径", Copy);
            actions.Controls.AddRange(new Control[] { pin, reveal, copy });
            clearRecent = Chip("清空记录", () => { app.RecentSearches.Clear(); Restart(); });
            actions.Controls.Add(clearRecent);
            Controls.Add(body);
            Controls.Add(categories);
            Controls.Add(top);
            Controls.Add(actions);
            Controls.Add(status);
            delay = new System.Windows.Forms.Timer { Interval = 155 };
            delay.Tick += (sender, args) => { delay.Stop(); Search(); };
            query.TextChanged += (sender, args) => Restart();
            query.KeyDown += Navigate;
            results.KeyDown += Navigate;
            results.DoubleClick += (sender, args) => OpenResult();
            results.SelectedIndexChanged += (sender, args) => UpdateActions();
            Shown += (sender, args) => FocusQuery();
            ApplyTheme();
            RefreshOptions();
        }

        private Button Chip(string label, Action action)
        {
            var button = new Button { Text = label, AutoSize = true, Height = 31, MinimumSize = new Size(60, 30),
                Font = detailFont, FlatStyle = FlatStyle.Flat, Cursor = Cursors.Hand, Margin = new Padding(3, 1, 3, 1) };
            button.FlatAppearance.BorderSize = 0;
            button.Click += (sender, args) => action();
            return button;
        }

        internal void FocusQuery()
        {
            if (WindowState == FormWindowState.Minimized) WindowState = FormWindowState.Normal;
            Activate();
            query.Focus();
            query.SelectAll();
        }

        internal void ApplyTheme()
        {
            string theme;
            app.Store.State.Preferences.TryGetValue("Theme", out theme);
            bool light = theme == "Light";
            if (theme == null || theme == "System")
            {
                try
                {
                    light = !Equals(Microsoft.Win32.Registry.GetValue(
                        @"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme", 1), 0);
                }
                catch (System.Security.SecurityException) { }
                catch (UnauthorizedAccessException) { }
                catch (IOException) { }
            }
            BackColor = light ? Color.FromArgb(243, 245, 248) : Color.FromArgb(32, 32, 32);
            ForeColor = light ? Color.FromArgb(25, 32, 44) : GridLook.Text;
            query.BackColor = results.BackColor = light ? Color.White : Color.FromArgb(44, 44, 44);
            query.ForeColor = results.ForeColor = ForeColor;
            secondary = status.ForeColor = light ? Color.FromArgb(77, 87, 103) : GridLook.Muted;
            accent = light ? Color.FromArgb(0, 91, 164) : Color.FromArgb(149, 205, 255);
            selected = light ? Color.FromArgb(221, 237, 252) : Color.FromArgb(44, 67, 87);
            TintCategories();
            results.Invalidate();
        }

        private static string LabelFor(string key)
        {
            switch (key)
            {
                case "app": return "应用";
                case "file": return "文件";
                case "folder": return "文件夹";
                case "pinned": return "收藏";
                case "calc": return "计算";
                case "command": return "指令";
                case "recent": return "最近";
                default: return "全部";
            }
        }

        private void DrawItem(object sender, DrawItemEventArgs args)
        {
            if (args.Index < 0 || args.Index >= results.Items.Count) return;
            var item = (SearchResult)results.Items[args.Index];
            var box = args.Bounds;
            using (var brush = new SolidBrush((args.State & DrawItemState.Selected) != 0 ? selected : results.BackColor))
                args.Graphics.FillRectangle(brush, box);
            const TextFormatFlags text = TextFormatFlags.SingleLine | TextFormatFlags.VerticalCenter |
                TextFormatFlags.NoPrefix | TextFormatFlags.EndEllipsis;
            string prefix = IsPinned(item.Path) ? "★ " : "";
            TextRenderer.DrawText(args.Graphics, prefix + LabelFor(item.Kind), detailFont,
                new Rectangle(box.Left + 9, box.Top, 70, box.Height), accent, text);
            int left = box.Left + 84, width = Math.Max(1, box.Width - 100);
            TextRenderer.DrawText(args.Graphics, item.Name, Font, new Rectangle(left, box.Top + 3, width, 24), ForeColor, text);
            TextRenderer.DrawText(args.Graphics, item.Path ?? item.Detail, detailFont,
                new Rectangle(left, box.Top + 26, width, 21), secondary, text);
        }

        private void TintCategories()
        {
            foreach (Button button in categories.Controls)
            {
                bool current = (string)button.Tag == category;
                button.BackColor = current ? selected : BackColor;
                button.ForeColor = current ? accent : ForeColor;
            }
        }

        internal void RefreshOptions()
        {
            clearRecent.Visible = app.Options.RecentSearches;
            category = app.Options.SearchCategory;
            TintCategories();
            Restart();
        }

        private bool lastIndexed;
        private string lastEverything;

        internal void RefreshSources()
        {
            if (lastIndexed != app.Store.State.SearchIndexed || lastEverything != app.Store.State.EverythingCli)
                Restart();
        }

        private void SelectCategory(string key)
        {
            category = key;
            TintCategories();
            Restart();
            query.Focus();
        }

        private void Restart()
        {
            lastIndexed = app.Store.State.SearchIndexed;
            lastEverything = app.Store.State.EverythingCli;
            generation++;
            if (pending != null) pending.Cancel();
            delay.Stop();
            // 查询变化后立即清除旧选择，等待新结果时按回车不会误开旧文件。
            results.Items.Clear();
            UpdateActions();
            status.Text = "输入文件名、= 算式或 > 格子指令，Ctrl+1～5 切换分类。";
            if (query.TextLength == 0) Search(); else delay.Start();
        }

        private void Navigate(object sender, KeyEventArgs args)
        {
            if (args.Control && args.KeyCode >= Keys.D1 && args.KeyCode <= Keys.D5)
                SelectCategory((string)categories.Controls[args.KeyValue - (int)Keys.D1].Tag);
            else if (args.Control && args.KeyCode == Keys.L) FocusQuery();
            else if (args.Control && args.KeyCode == Keys.D) TogglePin();
            else if (args.Control && args.KeyCode == Keys.C && (sender == results || query.SelectionLength == 0)) Copy();
            else if (args.KeyCode == Keys.Escape) Close();
            else if (args.KeyCode == Keys.Enter)
            {
                if (args.Alt) Reveal(); else OpenResult();
            }
            else if ((args.KeyCode == Keys.Down || args.KeyCode == Keys.Up) && sender == query && results.Items.Count > 0)
            {
                int index = Math.Max(0, Math.Min(results.Items.Count - 1, results.SelectedIndex + (args.KeyCode == Keys.Down ? 1 : -1)));
                results.ClearSelected();
                results.SelectedIndex = index;
            }
            else return;
            args.SuppressKeyPress = true;
        }

        private bool IsPinned(string path)
        {
            return path != null && pins.Contains(path, StringComparer.OrdinalIgnoreCase);
        }

        private void UpdateActions()
        {
            var item = results.SelectedItem as SearchResult;
            bool file = item != null && item.Path != null;
            bool calc = item != null && item.Kind == "calc";
            pin.Enabled = reveal.Enabled = file;
            pin.Text = file && IsPinned(item.Path) ? "取消收藏" : "收藏";
            copy.Enabled = file || calc;
            copy.Text = calc ? "复制结果" : "复制路径";
        }

        private void TogglePin()
        {
            var item = results.SelectedItem as SearchResult;
            if (item == null || item.Path == null) return;
            var next = pins.ToList();
            if (IsPinned(item.Path)) next.RemoveAll(path => References.Equal(path, item.Path));
            else next.Insert(0, item.Path);
            try
            {
                app.SavePins(next);
                pins = next.ToArray();
                UpdateActions();
                if (category == "pinned" || query.TextLength == 0) Restart();
                else results.Invalidate();
            }
            catch (Exception error) { status.Text = "收藏未保存 · " + error.Message; }
        }

        private void Reveal()
        {
            var item = results.SelectedItem as SearchResult;
            if (item != null && item.Path != null) app.Reveal(item.Path);
        }

        private void Copy()
        {
            var item = results.SelectedItem as SearchResult;
            if (item == null) return;
            var text = item.Kind == "calc" ? item.Name : string.Join(Environment.NewLine,
                results.SelectedItems.Cast<SearchResult>().Where(result => result.Path != null).Select(result => result.Path));
            if (text.Length == 0) return;
            try { Clipboard.SetText(text); status.Text = item.Kind == "calc" ? "已复制计算结果" : "已复制所选路径"; }
            catch (System.Runtime.InteropServices.ExternalException) { status.Text = "剪贴板正被占用，请重试。"; }
        }

        private void OpenResult()
        {
            var item = results.SelectedItem as SearchResult;
            if (item == null) return;
            if (item.Kind == "calc") { Copy(); return; }
            if (item.Kind == "recent") { query.Text = item.Name; query.SelectAll(); query.Focus(); return; }
            if (item.Kind == "command")
            {
                if (item.Command == "toggle")
                {
                    try { app.ToggleVisibility(); Close(); }
                    catch (Exception error) { status.Text = error.Message; }
                }
                else if (app.ShowSettings(item.Command)) Close();
                else status.Text = "请从 SoulDesk 设置打开桌面格子。";
                return;
            }
            if (item.Path == null || !app.TestPath(item.Path)) return;
            if (!File.Exists(item.Path) && !Directory.Exists(item.Path)) { status.Text = "原路径暂不可用。"; return; }
            string term = query.Text.Trim();
            if (app.Options.RecentSearches && term.Length > 0)
            {
                app.RecentSearches.RemoveAll(entry => References.Equal(entry, term));
                app.RecentSearches.Insert(0, term);
                if (app.RecentSearches.Count > 12) app.RecentSearches.RemoveAt(12);
            }
            app.Open(item.Path);
        }

        private IEnumerable<SearchResult> Shortcuts(string text)
        {
            var rows = new List<SearchResult>();
            if (app.Hosted)
            {
                rows.Add(new SearchResult { Title = "管理桌面格子", Command = "manager" });
                rows.Add(new SearchResult { Title = "新建格子", Command = "new" });
                rows.Add(new SearchResult { Title = "桌面整理", Command = "organization" });
                rows.Add(new SearchResult { Title = "文件与堆栈", Command = "file-settings" });
                rows.Add(new SearchResult { Title = "搜索与维护", Command = "search-settings" });
            }
            if (app.Phase == "attached" || app.Phase == "preview")
                rows.Add(new SearchResult { Title = app.QuickHidden ? "显示全部格子" : "临时隐藏格子", Command = "toggle" });
            foreach (var row in rows.Where(row => row.Title.IndexOf(text, StringComparison.OrdinalIgnoreCase) >= 0))
            {
                row.Kind = "command";
                row.Detail = row.Command == "toggle" ? "保留原来的布局和隐藏设置" : "打开 SoulDesk 主设置";
                yield return row;
            }
        }

        private void Present(SearchResult[] rows, string hint)
        {
            var old = results.SelectedItems.Cast<SearchResult>().Where(item => item.Path != null)
                .Select(item => item.Path).ToArray();
            int scroll = results.TopIndex;
            results.BeginUpdate();
            try
            {
                results.Items.Clear();
                results.Items.AddRange(rows);
                for (int i = 0; i < rows.Length; i++)
                    if (old.Contains(rows[i].Path, StringComparer.OrdinalIgnoreCase))
                        results.SetSelected(i, true);
                if (rows.Length > 0 && results.SelectedIndex < 0) results.SelectedIndex = 0;
                if (scroll > 0 && scroll < rows.Length) results.TopIndex = scroll;
            }
            finally { results.EndUpdate(); }
            UpdateActions();
            status.Text = hint;
        }

        private async void Search()
        {
            int request = generation;
            string term = query.Text.Trim();
            if (term.StartsWith(">", StringComparison.Ordinal))
            {
                Present(Shortcuts(term.Substring(1).Trim()).ToArray(), "格子指令 · 仅执行列表中的操作。");
                return;
            }
            string answer;
            if (SearchCalculation.TryCalculate(term, out answer))
            {
                Present(new[] { new SearchResult { Title = answer, Kind = "calc", Detail = term } }, "Enter 复制结果");
                return;
            }
            if (term.StartsWith("=", StringComparison.Ordinal))
            {
                Present(new SearchResult[0], "请检查算式。支持 +、−、×、÷、括号和百分数。");
                return;
            }
            var pinned = pins.Where(path => path.IndexOf(term, StringComparison.OrdinalIgnoreCase) >= 0)
                .Select(path => new SearchResult { Path = path, Kind = "pinned" });
            if (term.Length == 0 || category == "pinned")
            {
                var recent = app.RecentSearches.Select(entry => new SearchResult { Kind = "recent", Title = entry,
                    Detail = "再次搜索" });
                Present((category == "pinned" ? pinned : pinned.Concat(recent)).ToArray(), category == "pinned"
                    ? "Ctrl+D 收藏或取消收藏，最多 30 个项目。" : "输入文件名、= 算式或 > 格子指令，Ctrl+1～5 切换分类。");
                return;
            }

            bool desktop;
            string[] local = app.SearchPaths(out desktop);
            string filter = category;
            var options = app.Options;
            bool isolated = app.Isolated;
            bool indexed = app.Store.State.SearchIndexed;
            string everything = app.Store.State.EverythingCli;
            var active = new CancellationTokenSource();
            var token = active.Token;
            pending = active;
            IProgress<SearchResult[]> progress = new Progress<SearchResult[]>(rows =>
            {
                if (!IsDisposed && request == generation && pending == active)
                    Present(rows, rows.Length + " 项 · 正在补充其他来源…");
            });
            status.Text = "正在搜索…";
            try
            {
                await workers.WaitAsync(token);
                SearchBatch batch;
                try
                {
                    batch = await Task.Run(() =>
                    {
                        if (desktop)
                        {
                            try { local = local.Concat(ShellDesktop.Files().Select(item => item.Id)).ToArray(); }
                            catch (IOException) { }
                            catch (UnauthorizedAccessException) { }
                        }
                        return SearchIndex.Find(term, local, isolated, indexed, everything, options, filter, progress.Report, token);
                    }, token);
                }
                finally { workers.Release(); }
                if (IsDisposed || request != generation) return;
                string message = batch.Items.Count > 0 ? batch.Items.Count + " 项 · Enter 打开，Alt+Enter 打开位置" : "没有找到匹配项";
                Present(batch.Items.ToArray(), message + (string.IsNullOrEmpty(batch.Note) ? "" : " · " + batch.Note));
            }
            catch (OperationCanceledException) { }
            catch (Exception error)
            {
                if (!IsDisposed && request == generation) status.Text = "搜索未完成 · " + error.Message;
            }
            finally
            {
                if (pending == active) pending = null;
                active.Dispose();
            }
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing && !IsDisposed)
            {
                generation++;
                if (pending != null) pending.Cancel();
                delay.Dispose();
                detailFont.Dispose();
                Font.Dispose();
            }
            base.Dispose(disposing);
        }
    }

    internal sealed class SearchResult
    {
        internal string Path, Kind, Title, Detail, Command;
        internal string Name { get { return Title ?? System.IO.Path.GetFileName(Path); } }
        public override string ToString() { return Name + "  ·  " + (Path ?? Detail); }
    }

    internal sealed class SearchBatch
    {
        internal readonly List<SearchResult> Items = new List<SearchResult>();
        internal string Note;
    }
}
