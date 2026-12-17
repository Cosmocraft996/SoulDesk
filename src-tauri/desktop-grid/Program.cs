using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Windows.Forms;
using Timer = System.Windows.Forms.Timer;

namespace SoulDesk.DesktopGrid
{
    internal static class Program
    {
        [STAThread]
        private static int Main(string[] args)
        {
            if (args.Length < 2 || !References.IsLocalPath(args[1]))
                return 2;
            string root = Path.GetFullPath(args[1]);
            bool isolated = args.Contains("--isolated");
            bool preview = args.Contains("--demo");
            string hostRequests = null;
            int hostRequestsIndex = Array.IndexOf(args, "--host-requests");
            if (hostRequestsIndex >= 0)
            {
                Guid id;
                if (args[0] != "--open" || preview || hostRequestsIndex + 1 >= args.Length ||
                    !Guid.TryParseExact(args[hostRequestsIndex + 1], "N", out id))
                    return 2;
                hostRequests = Path.Combine(root, "host-" + id.ToString("N"));
            }
            string renderer = null;
            int rendererIndex = Array.IndexOf(args, "--renderer-exe");
            if (rendererIndex >= 0)
            {
                if (args[0] != "--open" || isolated && !preview || rendererIndex + 1 >= args.Length ||
                    !References.IsLocalPath(args[rendererIndex + 1]))
                    return 2;
                renderer = Path.GetFullPath(args[rendererIndex + 1]);
                if (!File.Exists(renderer))
                    return 2;
            }
            if (preview && (!isolated || args[0] != "--open" ||
                !Path.GetFileName(root).StartsWith("desktop-integration-", StringComparison.Ordinal) ||
                !File.Exists(Path.Combine(root, "isolated-test-data.marker"))))
                return 2;
            try
            {
                Directory.CreateDirectory(root);
                var recovery = new Recovery(root);
                if (args[0] == "--guard" && args.Length == 3 && !isolated)
                {
                    using (var guard = new Mutex(false, "Local\\SoulDesk.DesktopGrid.Guard"))
                    {
                        if (!Acquire(guard, 3000))
                            return 3;
                        try { recovery.RunGuard(args[2]); }
                        finally { guard.ReleaseMutex(); }
                    }
                    return 0;
                }
                if (args[0] == "--restore")
                {
                    // 主动恢复系统图标即暂停。即使开关写入失败也要尝试交还桌面。
                    try { GridActivation.Save(root, false); }
                    finally { if (!isolated) recovery.RequestRestore(); }
                    return 0;
                }
                if (args[0] != "--open")
                    return 2;
                using (var mutex = new Mutex(false, MutexName(root, "ui")))
                {
                    // 更新后宿主可能已经重启，旧控制器还在交还桌面。
                    if (!Acquire(mutex, hostRequests == null ? 0 : 4000))
                    {
                        if (hostRequests == null) recovery.Signal("open", "");
                        return 0;
                    }
                    try
                    {
                        Native.DpiAware();
                        Application.EnableVisualStyles();
                        Application.SetCompatibleTextRenderingDefault(false);
                        Application.SetUnhandledExceptionMode(UnhandledExceptionMode.ThrowException);
                        int parent;
                        long started;
                        WindowIdentity host = null;
                        int index = Array.IndexOf(args, "--parent");
                        if (index >= 0 && index + 2 < args.Length && int.TryParse(args[index + 1], out parent) &&
                            long.TryParse(args[index + 2], out started))
                        {
                            if (started == 0)
                            {
                                using (var process = Process.GetProcessById(parent))
                                    started = process.StartTime.ToUniversalTime().Ticks;
                            }
                            host = new WindowIdentity { Pid = parent, Started = started,
                                Session = Process.GetCurrentProcess().SessionId };
                        }
                        using (var app = new GridApplication(root, isolated, host, preview, renderer, hostRequests))
                            Application.Run(app);
                    }
                    finally { mutex.ReleaseMutex(); }
                }
                return 0;
            }
            catch (Exception error)
            {
                try { LocalJson.Write(Path.Combine(root, "last-error.json"),
                    new { message = isolated ? error.Message : null, type = error.GetType().FullName, code = error.HResult,
                        stack = isolated ? error.StackTrace : new StackTrace(error, false).ToString() }); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
                if (args[0] == "--open")
                {
                    if (!isolated)
                    {
                        try { new Recovery(root).RequestRestore(); }
                        catch (IOException) { }
                        catch (InvalidOperationException) { }
                    }
                    if (hostRequests == null)
                        MessageBox.Show(error.Message, "SoulDesk · 桌面格子", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                }
                return 1;
            }
        }

        internal static Process Start(string mode, string root, string suffix)
        {
            string executable = mode == "--guard" ? Path.ChangeExtension(Application.ExecutablePath, ".guard.exe") :
                Application.ExecutablePath;
            return Process.Start(new ProcessStartInfo(executable,
                mode + " \"" + root.TrimEnd('\\') + "\"" + suffix) { UseShellExecute = false, CreateNoWindow = true });
        }

        private static string MutexName(string root, string purpose)
        {
            using (var hash = SHA256.Create())
                return "Local\\SoulDesk.DesktopGrid." + purpose + "." +
                    Convert.ToBase64String(hash.ComputeHash(Encoding.UTF8.GetBytes(root.ToUpperInvariant()))).Replace('/', '_');
        }

        private static bool Acquire(Mutex mutex, int milliseconds)
        {
            try { return mutex.WaitOne(milliseconds); }
            catch (AbandonedMutexException) { return true; }
        }
    }

    internal sealed class GridApplication : ApplicationContext
    {
        private static readonly TimeSpan FileSyncInterval = TimeSpan.FromSeconds(2);
        private readonly string root;
        private readonly Recovery recovery;
        private readonly WindowIdentity host;
        private readonly GridControlWindow owner;
        private readonly Timer timer;
        private readonly GridManager manager;
        private readonly string rendererExecutable;
        private readonly GridHostSettings hostSettings;
        private GridRendererSession renderer;
        private DesktopFileChanges fileChanges;
        private DesktopFolderView desktopView;
        private HashSet<string> confirmedExclusions;
        private DateTime retryFilterAt;
        private int filterRetrySeconds;
        private readonly List<GridSurface> surfaces = new List<GridSurface>();
        private readonly DesktopFileTracker tracked = new DesktopFileTracker();
        private List<DesktopItem> icons = new List<DesktopItem>();
        private ShellDesktop shell;
        private Process guard;
        private GridLease lease;
        private readonly GridClock clock = new GridClock();
        private Stopwatch preparing;
        private bool enabled, desired, exiting, waitingForHost, rebuilding, reattachOnDetach, threadExited;
        private bool organizing;
        private DateTime nextAttach, nextSync, reconnectUntil, nextBackupCheck;
        internal string BackupError { get; private set; }
        private string topology, attachedTopology, changingTopology;
        private int topologyTicks;
        private readonly Dictionary<string, Rectangle> initialBounds = new Dictionary<string, Rectangle>();
        internal string Status { get; private set; }
        internal bool Isolated { get; private set; }
        internal bool IsPreview { get; private set; }
        internal bool Active { get { return enabled || desired || reattachOnDetach; } }
        internal string Phase
        {
            get
            {
                if (Store.NeedsRecovery) return "recovery";
                if (Isolated) return enabled ? "preview" : "paused";
                if (enabled) return "attached";
                if (Active) return "attaching";
                return lease == null ? "paused" : "detaching";
            }
        }
        internal bool Hotkey { get { return owner.SearchRegistered; } }
        internal bool VisibilityHotkey { get { return owner.VisibilityRegistered; } }
        internal bool QuickHidden { get; private set; }
        internal GridLocalOptions Options { get; private set; }
        internal readonly List<string> RecentSearches = new List<string>();
        internal bool IsOrganizing { get { return organizing; } }
        internal bool Hosted { get { return hostSettings != null; } }
        internal bool CanEnable { get { return !Store.NeedsRecovery && (!Hosted || Isolated || rendererExecutable != null); } }
        internal GridStore Store { get; private set; }
        internal GridOrganization Organization { get; private set; }

        internal GridApplication(string root, bool isolated, WindowIdentity host, bool preview = false,
            string rendererExecutable = null, string hostRequests = null)
        {
            this.root = root;
            this.host = host;
            this.rendererExecutable = rendererExecutable;
            Isolated = isolated;
            IsPreview = preview;
            recovery = new Recovery(root);
            if (!isolated)
                recovery.RecoverAbandoned();
            bool firstPreview = preview && !File.Exists(Path.Combine(root, "layout.json"));
            Store = new GridStore(root);
            if (Store.NeedsRecovery && hostRequests == null)
                throw new InvalidDataException("无法读取格子布局，请从 SoulDesk 设置中恢复。");
            Organization = new GridOrganization(root);
            if (hostRequests != null) hostSettings = new GridHostSettings(this, root, hostRequests);
            Options = GridLocalOptions.Load(root);
            owner = new GridControlWindow(ShowSearch, () =>
            {
                if (!enabled) return;
                try { ToggleVisibility(); }
                catch (IOException error) { Report(error.Message); }
                catch (UnauthorizedAccessException error) { Report(error.Message); }
            });
            if (!Store.NeedsRecovery && !isolated) owner.ReplaceShortcut(true, Options.SearchShortcut, true, null);
            manager = new GridManager(this);
            if (Store.NeedsRecovery)
                Status = "无法读取格子布局，请先恢复。";
            else if (isolated)
            {
                var fixtures = Path.Combine(root, "fixtures");
                Directory.CreateDirectory(fixtures);
                icons = Directory.GetFileSystemEntries(fixtures).Select(DesktopItem.FromPath).ToList();
                if (firstPreview)
                    SeedPreview(fixtures);
                enabled = !Hosted;
                Status = "隔离预览 · 使用测试目录";
                if (rendererExecutable != null)
                    renderer = new GridRendererSession(root);
                Render();
                if (renderer != null)
                    renderer.Start(rendererExecutable);
            }
            else
                Status = "Windows 桌面图标正在显示";
            recovery.Signal("open", "handled");
            timer = new Timer { Interval = 250 };
            timer.Tick += Tick;
            timer.Start();
            if (!Store.NeedsRecovery && File.Exists(Path.Combine(root, "organization-history.json")))
                RecoverOrganization();
            if (!Hosted && (!preview || Store.State.Boxes.Count == 0))
                ShowManager();
        }

        private void SeedPreview(string fixtures)
        {
            string mapped = Path.Combine(fixtures, "资料目录");
            var files = Directory.GetFiles(fixtures);
            var screen = Screen.PrimaryScreen;
            string monitorId = Native.MonitorId(screen);
            string profile = Topology();
            Store.Change(state =>
            {
                var first = state.Add("项目文件", null);
                state.Attach(first.Current().Id, files);
                state.Place(profile, first.Id, new GridPosition { Monitor = monitorId, X = .73, Y = .25, Width = 328, Height = 205 });
                if (Directory.Exists(mapped))
                {
                    var second = state.Add("资料目录", mapped);
                    second.Collapsed = true;
                    state.Place(profile, second.Id, new GridPosition { Monitor = monitorId, X = .73, Y = .66, Width = 328, Height = 184 });
                }
            });
        }

        internal void ShowManager()
        {
            if (Hosted)
            {
                ShowSettings();
                return;
            }
            if (Store.NeedsRecovery) return;
            manager.RefreshState();
            manager.Show();
            manager.WindowState = FormWindowState.Normal;
            manager.Activate();
        }

        internal void ShowSearch()
        {
            var window = Application.OpenForms.OfType<GridSearch>().FirstOrDefault();
            if (window == null) new GridSearch(this).Show();
            else
            {
                window.FocusQuery();
            }
        }

        private GridRendererSession settingsRenderer;

        internal bool ShowSettings(string page = null, string tabId = null)
        {
            if (Hosted)
            {
                // 使用主宿主的单实例导航，独立验收入口仍能打开原有设置窗口。
                using (var process = host == null ? null : host.OpenProcess())
                {
                    if (process == null) return false;
                    string tab = page == "file-settings" || page == "stack-rules" ? "grid-files" :
                        page == "organization" ? "grid-organize" : page == "layout" ? "grid-layout" :
                        page == "search-settings" ? "grid-extras" : "grid-general";
                    try
                    {
                        using (Process.Start(new ProcessStartInfo(process.MainModule.FileName,
                            "--desktop-grid-settings " + tab) { UseShellExecute = false, CreateNoWindow = true })) { }
                        hostSettings.Focus(tab, page, tabId);
                        return true;
                    }
                    catch (System.ComponentModel.Win32Exception error) { Report(error.Message); return false; }
                    catch (InvalidOperationException error) { Report(error.Message); return false; }
                }
            }
            if (rendererExecutable == null)
                return false;
            try
            {
                if (settingsRenderer == null || settingsRenderer.Exited)
                {
                    if (settingsRenderer != null) settingsRenderer.Dispose();
                    settingsRenderer = new GridRendererSession(root, settingsOnly: true);
                    settingsRenderer.PublishSettings(Store.State, Isolated, true, page, DisplayChoices());
                    settingsRenderer.Start(rendererExecutable);
                }
                else settingsRenderer.PublishSettings(Store.State, Isolated, true, page, DisplayChoices());
                return true;
            }
            catch (Exception error)
            {
                if (settingsRenderer != null) settingsRenderer.Dispose();
                settingsRenderer = null;
                Report(error.Message);
                return false;
            }
        }

        internal void ChangeOption(string key, string value)
        {
            var next = Options.Change(key, value);
            Action save = () => LocalJson.Write(Path.Combine(root, "local-options.json"), next);
            bool search = key == "search-shortcut";
            if (!Isolated && (search || key == "visibility-shortcut"))
            {
                if (value == (search ? Options.SearchShortcut : Options.VisibilityShortcut) &&
                    (search ? Hotkey : VisibilityHotkey)) return;
                if (!owner.ReplaceShortcut(search, value, search || enabled, save))
                    throw new InvalidOperationException("该快捷键已被占用，原设置未改变。");
            }
            else save();
            Options = next;
            if (!next.RecentSearches) RecentSearches.Clear();
            if (key == "offline-display") Render();
            if (key == "backup-hours" || key == "backup-count") CheckBackup();
            if (key.StartsWith("search-", StringComparison.Ordinal) || key == "recent-searches")
                foreach (var popup in Application.OpenForms.OfType<GridSearch>()) popup.RefreshOptions();
        }

        internal void ToggleVisibility()
        {
            if (!enabled) throw new InvalidOperationException("请先启用桌面格子。");
            bool hide = !QuickHidden;
            if (renderer != null) renderer.SetVisible(!hide);
            foreach (var surface in surfaces)
                if (hide) surface.Hide(); else surface.ShowSurface();
            QuickHidden = hide;
            manager.RefreshState();
        }

        internal void ResumeIfEnabled(bool afterSleep = false)
        {
            if (exiting || !GridActivation.ShouldResume(root, Isolated, CanEnable)) return;
            if (afterSleep)
            {
                // 守护可能先于电源通知退出，也可能还在交还图标。健康会话只预留重连时间。
                reconnectUntil = DateTime.UtcNow.AddSeconds(90);
                if (preparing != null) preparing.Restart();
            }
            if (Active || lease != null) return;
            desired = true;
            Status = "正在恢复桌面格子";
        }

        internal bool ShouldReconnect(bool sameDesktop, DateTime now)
        {
            // 已经接管过的同一桌面也可能在唤醒期间失去守护。窗口期外仍按故障交还。
            return reattachOnDetach || (desired && (!sameDesktop || now < reconnectUntil));
        }

        internal void SetEnabled(bool value)
        {
            if (value && !CanEnable)
                throw new InvalidOperationException("当前安装包缺少桌面格子运行文件。");
            if (value && !Active && lease != null)
                throw new InvalidOperationException("正在交还 Windows 桌面图标，请稍后再启用。");
            // 仅明确的开关操作改变偏好。退出、临时隐藏和运行故障都可能释放桌面。
            GridActivation.Save(root, value);
            if (Active != value) Toggle();
        }

        internal void Toggle()
        {
            if (!Active && !CanEnable)
            {
                Report("当前安装包缺少桌面格子运行文件。");
                return;
            }
            if (Isolated)
            {
                enabled = !enabled;
                QuickHidden = false;
                Status = enabled ? "隔离预览 · 使用测试目录" : "隔离预览已暂停";
                Render();
                manager.RefreshState();
                return;
            }
            if (desired || lease != null)
                Stop(false);
            else
            {
                desired = true;
                nextAttach = DateTime.MinValue;
                reconnectUntil = DateTime.MinValue;
                Attach();
            }
        }

        internal void Stop(bool exit)
        {
            exiting |= exit;
            QuickHidden = false;
            desired = false;
            enabled = false;
            reattachOnDetach = false;
            reconnectUntil = DateTime.MinValue;
            ReleaseDesktopSurfaces();
            if (lease == null)
            {
                preparing = null;
                shell = null;
                Status = "Windows 桌面图标正在显示";
                if (exiting)
                {
                    ExitAfterHistoryCloses();
                    return;
                }
            }
            else
            {
                recovery.Signal("stop", lease.Token);
                Status = "正在交还 Windows 桌面图标";
            }
            manager.RefreshState();
        }

        private void Attach()
        {
            var candidate = ShellDesktop.Find();
            if (candidate == null || !Native.IsWindowVisible(candidate.View.Hwnd))
            {
                nextAttach = DateTime.UtcNow.AddSeconds(2);
                Status = "等待可见的 Windows 桌面图标";
                manager.RefreshState();
                return;
            }
            try
            {
                shell = candidate;
                ClearFilterRetry();
                icons = ShellDesktop.Files();
                tracked.Reset(icons, Store.State.AutoSort);
                topology = attachedTopology = Topology();
                changingTopology = null;
                topologyTicks = 0;
                if (rendererExecutable != null)
                    renderer = new GridRendererSession(root, shell.Host, readDesktopFiles: ReadDesktopForDrop);
                Render();
                if (renderer == null)
                    StartGuard();
                else
                {
                    renderer.Start(rendererExecutable);
                    preparing = Stopwatch.StartNew();
                    Status = "正在准备 WinUI 桌面格子";
                    manager.RefreshState();
                }
            }
            catch (Exception error)
            {
                FailAttach(error.Message);
            }
        }

        private IEnumerable<string> ReadDesktopForDrop()
        {
            if (!enabled || Isolated || shell == null) return new string[0];
            // 验证失败时也要让正常目录扫描看到这批变化，不能在这里提前消费通知。
            icons = ShellDesktop.Files();
            return icons.Select(item => item.Id);
        }

        private void StartGuard()
        {
            var offer = new GridLease
            {
                Token = GridState.NewId(), Owner = WindowIdentity.Read(owner.Handle), Desktop = shell.View,
                SystemView = true
            };
            if (renderer != null)
                renderer.AddToLease(offer);
            LocalJson.Write(recovery.PathFor("offer"), offer);
            guard = Program.Start("--guard", root, " " + offer.Token);
            lease = offer;
            preparing = Stopwatch.StartNew();
            Status = "正在连接 Windows 桌面";
            manager.RefreshState();
        }

        // 没有真实桌面引用时不接管任何桌面项目。映射目录、搜索格子和其他文件引用也不影响桌面。
        private void UpdateDesktopFilter(HashSet<string> excluded)
        {
            if (excluded.Count == 0 || !icons.Any(item => excluded.Contains(item.Id)))
            {
                CloseDesktopFilter(true);
                ClearFilterRetry();
                return;
            }
            if (DateTime.UtcNow < retryFilterAt) return;
            try
            {
                if (desktopView == null)
                {
                    desktopView = new DesktopFolderView();
                    owner.WallpaperChanged = false;
                    desktopView.PrepareDesktop(shell.View, excluded);
                }
                else desktopView.ChangeFilter(excluded);
            }
            catch (Exception error) { FallbackToExplorer(error); }
        }

        private void PrepareDesktopFilter()
        {
            if (desktopView == null)
            {
                if (filterRetrySeconds > 0 && DateTime.UtcNow >= retryFilterAt && shell != null && lease != null)
                    UpdateDesktopFilter(DesktopFolderView.Exclusions(Store.State.Tabs(), ShellDesktop.Folders(), icons));
                return;
            }
            try
            {
                if (owner.WallpaperChanged)
                {
                    owner.WallpaperChanged = false;
                    desktopView.RefreshWallpaper();
                }
                if (desktopView.Loading)
                {
                    if (!desktopView.Ready()) return;
                    desktopView.Present(owner.Handle);
                }
                bool changed = !ReferenceEquals(confirmedExclusions, desktopView.Excluded);
                if ((changed || topologyTicks == 0) && !DesktopFolderView.Active(lease))
                    throw new InvalidOperationException("Windows 文件视图已经失效。");
                // 守护进程确认新视图后才让出原列表。在此之前，新加入的项目仍只显示在桌面。
                if (!changed || !desktopView.HandoffComplete(lease.Desktop.Hwnd)) return;
                confirmedExclusions = desktopView.Excluded;
                ClearFilterRetry();
            }
            catch (Exception error) { FallbackToExplorer(error); return; }
            if (renderer != null) renderer.PublishDesktopVisibility(confirmedExclusions);
        }

        private void ClearFilterRetry()
        {
            if (filterRetrySeconds > 0 && enabled)
                Report("桌面格子已启用");
            filterRetrySeconds = 0;
            retryFilterAt = DateTime.MinValue;
        }

        private void FallbackToExplorer(Exception error)
        {
            filterRetrySeconds = Math.Min(30, Math.Max(2, filterRetrySeconds * 2));
            retryFilterAt = DateTime.UtcNow.AddSeconds(filterRetrySeconds);
            CloseDesktopFilter(false);
            string reason = error is InvalidOperationException ? error.Message :
                "Windows 文件视图不可用（0x" + error.HResult.ToString("X8") + "）。";
            if (renderer != null) renderer.PublishDesktopVisibility(null, reason);
            Report("桌面项目暂留在原处，将自动重试 · " + reason);
        }

        private void CloseDesktopFilter(bool save)
        {
            confirmedExclusions = null;
            if (desktopView == null) return;
            var closing = desktopView;
            desktopView = null;
            DesktopFolderView.Withdraw(owner.Handle);
            try
            {
                if (save && closing.Visible && attachedTopology == Topology() &&
                    !DesktopFolderView.TryArrangement(closing.SaveArrangement))
                    Report("Windows 桌面未能同步最新排列。");
            }
            catch (COMException) { Report("Windows 桌面未能同步最新排列。"); }
            catch (InvalidOperationException) { Report("桌面已变化，保留原来的排列。"); }
            finally { closing.Dispose(); }
        }

        private void FailAttach(string message)
        {
            desired = DateTime.UtcNow < reconnectUntil;
            nextAttach = DateTime.UtcNow.AddMilliseconds(1800);
            preparing = null;
            ClearSurfaces();
            CloseRenderer();
            shell = null;
            Status = message;
            string diagnostic = message.Contains(@":\") || message.Contains(@"\\") || message.Contains(":/")
                ? "格子连接失败，请检查文件访问权限。" : message;
            try { LocalJson.Write(recovery.PathFor("attach-error"), new { message = diagnostic }); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
            manager.RefreshState();
        }

        private void CheckBackup()
        {
            nextBackupCheck = DateTime.UtcNow.AddMinutes(1);
            BackupError = null;
            try { Store.BackupIfDue(Options, DateTime.UtcNow); }
            catch (IOException error) { BackupError = error.Message; }
            catch (UnauthorizedAccessException error) { BackupError = error.Message; }
            catch (InvalidDataException error) { BackupError = error.Message; }
            catch (InvalidOperationException error) { BackupError = error.Message; }
        }

        private void Tick(object sender, EventArgs e)
        {
            if (exiting && lease == null)
            {
                ExitAfterHistoryCloses();
                return;
            }
            if (Hosted && !Isolated && !exiting && (clock.Poll() || owner.Resumed))
            {
                owner.Resumed = false;
                ResumeIfEnabled(afterSleep: true);
            }
            if (settingsRenderer != null)
            {
                if (settingsRenderer.Exited)
                {
                    string error = settingsRenderer.Error;
                    settingsRenderer.Dispose();
                    settingsRenderer = null;
                    if (error != null) Report("设置窗口未能打开 · " + error);
                }
                else if (settingsRenderer.ApplyRequest(Store, show: (command, tab) =>
                    Post(() => manager.OpenSettingsAction(command))))
                {
                    Render();
                    manager.RefreshState();
                }
                else if (settingsRenderer.PublishTimedOut)
                {
                    settingsRenderer.Dispose();
                    settingsRenderer = null;
                    Report("格子设置窗口更新失败，请重新打开设置。");
                }
            }
            if (renderer != null)
            {
                if (Isolated && renderer.Exited)
                {
                    Stop(true);
                    return;
                }
                if (renderer.ApplyRequest(Store, topology, PositionForRenderer,
                    (command, tab) => Post(() => manager.OpenGridAction(command, tab))))
                {
                    // 用户主动重新拖入时立即复查，不沿用上一次失败后的退避时间。
                    if (renderer.AcceptedDrop) retryFilterAt = DateTime.MinValue;
                    Render();
                    manager.RefreshState();
                }
                if (renderer.PublishTimedOut && enabled && lease != null)
                {
                    // 长时间无法送达时先交还桌面，换用新会话从已保存的布局恢复。
                    Reattach();
                    Report("格子界面暂时无法更新，正在重新连接。");
                    return;
                }
            }
            if (!waitingForHost && host != null)
                using (var process = host.OpenProcess())
                    if (process == null)
                    {
                        waitingForHost = true;
                        Stop(true);
                        return;
                    }
            if (recovery.Signaled("open", ""))
            {
                recovery.Signal("open", "handled");
                ShowManager();
            }
            if (!exiting && Options.BackupHours > 0 && DateTime.UtcNow >= nextBackupCheck)
                CheckBackup();
            // 等待 Explorer、准备首帧和隔离运行均没有可用租约。主动恢复图标也必须取消这次启用。
            if (Hosted && Active && (Isolated || !enabled) && !GridActivation.Saved(root))
                Stop(false);
            if (hostSettings != null && !exiting)
                hostSettings.HandleRequest(manager);
            if (lease != null)
            {
                if ((desired || reattachOnDetach) && recovery.Signaled("restore", lease.Token))
                    Stop(false);
                bool sameDesktop = ShellDesktop.Matches(lease.Desktop);
                bool guardExited = guard.HasExited;
                if (!sameDesktop || guardExited)
                {
                    bool shouldResume = ShouldReconnect(sameDesktop, DateTime.UtcNow);
                    ReleaseDesktopSurfaces();
                    if (sameDesktop && !recovery.Signaled("done", lease.Token))
                    {
                        try { recovery.Restore(lease); }
                        catch (InvalidOperationException) { return; }
                    }
                    preparing = null;
                    lease = null;
                    guard.Dispose();
                    guard = null;
                    shell = null;
                    enabled = false;
                    desired = shouldResume;
                    reattachOnDetach = false;
                    if (shouldResume && DateTime.UtcNow >= reconnectUntil)
                        reconnectUntil = DateTime.UtcNow.AddSeconds(90);
                    nextAttach = DateTime.UtcNow.AddMilliseconds(1600);
                    Status = shouldResume ? "正在等待 Explorer 恢复" : "Windows 桌面图标正在显示";
                    manager.RefreshState();
                    if (exiting)
                        ExitAfterHistoryCloses();
                    return;
                }
                if (desired && !enabled && recovery.Signaled("ready", lease.Token))
                {
                    enabled = true;
                    preparing = null;
                    reconnectUntil = DateTime.MinValue;
                    owner.ReplaceShortcut(false, Options.VisibilityShortcut, true, null);
                    Status = "桌面格子已启用";
                    Render();
                    manager.RefreshState();
                }
                if (desired && preparing != null && preparing.ElapsedMilliseconds > 55000)
                {
                    if (DateTime.UtcNow < reconnectUntil)
                        Reattach();
                    else
                        Stop(false);
                }
            }
            else if (desired && renderer != null && preparing != null)
            {
                try
                {
                    if (!ShellDesktop.Matches(shell.View) || !Native.IsWindowVisible(shell.View.Hwnd))
                    {
                        reconnectUntil = DateTime.UtcNow.AddSeconds(90);
                        FailAttach("正在等待 Explorer 恢复");
                    }
                    else if (renderer.Exited)
                        FailAttach(renderer.Error ?? "WinUI 桌面格子启动失败");
                    else if (renderer.Ready())
                        StartGuard();
                    else if (preparing.ElapsedMilliseconds > 55000)
                        FailAttach("WinUI 桌面格子未在规定时间内完成首帧");
                }
                catch (Exception error) { FailAttach(error.Message); }
            }
            else if (desired && DateTime.UtcNow >= nextAttach)
                Attach();
            if (!enabled)
                return;
            // 身份和守护仍按每次心跳核对。显示器组合每秒探测，连续两次相同才重接，
            // 避免临时分辨率、任务栏或唤醒时的一帧布局变化导致反复隐藏窗口。
            if (++topologyTicks >= 4)
            {
                topologyTicks = 0;
                string current = Topology();
                if (!Isolated && current != attachedTopology)
                {
                    if (changingTopology == current) Reattach();
                    else changingTopology = current;
                    return;
                }
                changingTopology = null;
                if (topology != current) { Render(); return; }
            }
            if (changingTopology != null) return;
            PrepareDesktopFilter();
            if (DateTime.UtcNow >= nextSync)
            {
                nextSync = DateTime.UtcNow + FileSyncInterval;
                SyncFiles();
            }
        }

        private void Reattach()
        {
            desired = false;
            reattachOnDetach = true;
            enabled = false;
            ReleaseDesktopSurfaces();
            recovery.Signal("stop", lease.Token);
        }

        private void ReleaseDesktopSurfaces()
        {
            CloseDesktopFilter(!reattachOnDetach && changingTopology == null);
            owner.ReplaceShortcut(false, "", false, null);
            StopWatchingFiles();
            ClearSurfaces();
            if (!Isolated) CloseRenderer();
        }

        private void StopWatchingFiles()
        {
            if (fileChanges != null) fileChanges.Dispose();
            fileChanges = null;
        }

        private void SyncFiles()
        {
            if (Isolated) return;
            try
            {
                if (fileChanges == null) fileChanges = new DesktopFileChanges(ShellDesktop.Folders());
                bool changed = false;
                bool visibilityChanged = false;
                if (fileChanges.ScanDue(DateTime.UtcNow))
                {
                    icons = ShellDesktop.Files();
                    changed = tracked.Update(icons);
                    if (desktopView != null && confirmedExclusions != null)
                    {
                        try
                        {
                            var retained = desktopView.RecheckFilter();
                            if (retained != null)
                            {
                                confirmedExclusions = retained;
                                visibilityChanged = true;
                            }
                        }
                        catch (Exception error) { FallbackToExplorer(error); }
                    }
                }
                if (AutoSort(tracked, DateTime.UtcNow)) Render();
                else if (changed) Render(filesOnly: true);
                else if (visibilityChanged && renderer != null) renderer.PublishDesktopVisibility(confirmedExclusions);
                foreach (var surface in surfaces) surface.RefreshMappedFolder();
            }
            catch (IOException) { StopWatchingFiles(); }
            catch (UnauthorizedAccessException) { StopWatchingFiles(); }
        }

        private const string AutoSortRetry = "自动整理暂时无法保存，项目仍在桌面，将自动重试。";

        internal bool AutoSort(DesktopFileTracker files, DateTime now)
        {
            if (Status == AutoSortRetry && (!Store.State.AutoSort || !files.Retrying)) Report("桌面格子已启用");
            if (!Store.State.AutoSort || !files.Waiting) return false;
            var stable = files.Stable(now, GridPreferences.Integer(Store.State, "AutoSortDelaySeconds", 4));
            if (stable.Count == 0) return false;
            var changes = Propose(stable);
            // 没有匹配规则的项目不再等待。写入受阻时只保留本次命中的路径，下次重新核对规则和文件。
            var paths = changes.Select(change => change.Key.Id).ToArray();
            files.Complete(stable.Select(item => item.Id).Except(paths, StringComparer.OrdinalIgnoreCase));
            if (changes.Count == 0)
                return false;
            try
            {
                Store.Change(state => Apply(state, changes), true);
                files.Complete(paths);
                if (Status == AutoSortRetry && !files.Retrying) Report("桌面格子已启用");
                return true;
            }
            catch (InvalidDataException error) { Report("自动整理未保存，项目仍在桌面 · " + error.Message); }
            catch (IOException) { files.Retry(paths, now); Report(AutoSortRetry); return false; }
            catch (UnauthorizedAccessException) { files.Retry(paths, now); Report(AutoSortRetry); return false; }
            catch (InvalidOperationException error) { Report("自动整理未保存，项目仍在桌面 · " + error.Message); }
            files.Complete(paths);
            return false;
        }

        internal List<DesktopItem> DesktopItems()
        {
            return Isolated || shell != null ? icons.ToList() : ShellDesktop.Files();
        }

        internal string[] SearchPaths(out bool readDesktop)
        {
            readDesktop = !Isolated && shell == null;
            var desktop = readDesktop ? Enumerable.Empty<string>() : icons.Select(item => item.Id);
            return desktop.Concat(Store.State.Tabs().SelectMany(tab =>
                tab.Folder == null ? tab.Items.AsEnumerable() : new[] { tab.Folder }))
                .Where(TestPath).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
        }

        internal string[] PinnedResults()
        {
            return (LocalJson.TryRead<string[]>(Path.Combine(root, "search-pins.json")) ?? new string[0])
                .Where(TestPath).Distinct(StringComparer.OrdinalIgnoreCase).Take(30).ToArray();
        }

        internal void SavePins(IEnumerable<string> paths)
        {
            var items = paths.Where(TestPath).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
            if (items.Length > 30) throw new InvalidOperationException("最多收藏 30 个项目。");
            LocalJson.Write(Path.Combine(root, "search-pins.json"), items);
        }

        internal List<KeyValuePair<DesktopItem, GridTab>> ProposeDesktopOrganization()
        {
            try
            {
                return Propose(Isolated ? icons : ShellDesktop.Files());
            }
            catch (IOException error)
            {
                Report("无法读取桌面文件 · " + error.Message);
                return null;
            }
            catch (UnauthorizedAccessException error)
            {
                Report("无法读取桌面文件 · " + error.Message);
                return null;
            }
        }

        internal bool TestPath(string path)
        {
            return References.IsLocalPath(path) && (!Isolated || Path.GetFullPath(path)
                .StartsWith(Path.Combine(root, "fixtures") + "\\", StringComparison.OrdinalIgnoreCase));
        }

        internal IEnumerable<DesktopItem> Candidates(IEnumerable<DesktopItem> items)
        {
            var assigned = new HashSet<string>(Store.State.Tabs().SelectMany(tab => tab.Items), StringComparer.OrdinalIgnoreCase);
            var skip = GridState.Patterns(Options.SkipPatterns);
            return items.Where(item => (!item.Shared || Store.State.IncludePublic) && !assigned.Contains(item.Id) &&
                TestPath(item.Id) && !skip.Any(pattern => GridState.MatchName(pattern, Path.GetFileName(item.Id))) &&
                IsOrganizable(item.Id));
        }

        internal List<KeyValuePair<DesktopItem, GridTab>> Propose(IEnumerable<DesktopItem> items)
        {
            var targets = Store.State.Tabs().Where(tab => tab.AcceptsReferences &&
                !string.IsNullOrWhiteSpace(tab.Rules)).Select(tab => new { Tab = tab, Rules = GridState.Patterns(tab.Rules) }).ToList();
            var plan = new List<KeyValuePair<DesktopItem, GridTab>>();
            if (targets.Count == 0) return plan;
            foreach (var item in Candidates(items))
            {
                string name = Path.GetFileName(item.Id);
                var target = targets.FirstOrDefault(entry => entry.Rules.Any(rule => GridState.MatchName(rule, name)));
                if (target != null) plan.Add(new KeyValuePair<DesktopItem, GridTab>(item, target.Tab));
            }
            return plan;
        }

        private static bool IsOrganizable(string path)
        {
            try
            {
                var attributes = File.GetAttributes(path);
                return References.Displayable(path, attributes) && (attributes & (FileAttributes.System | FileAttributes.Temporary)) == 0 &&
                    !path.EndsWith(".tmp", StringComparison.OrdinalIgnoreCase) &&
                    !path.EndsWith(".part", StringComparison.OrdinalIgnoreCase) &&
                    !path.EndsWith(".crdownload", StringComparison.OrdinalIgnoreCase);
            }
            catch (IOException) { return false; }
            catch (UnauthorizedAccessException) { return false; }
        }

        internal static void Apply(GridState state, IEnumerable<KeyValuePair<DesktopItem, GridTab>> changes)
        {
            foreach (var group in changes.GroupBy(change => change.Value.Id))
                state.Attach(group.Key, group.Select(change => change.Key.Id));
        }

        internal async System.Threading.Tasks.Task RestoreOrganizedItem(string id)
        {
            if (organizing) return;
            organizing = true;
            try
            {
                var item = await System.Threading.Tasks.Task.Run(() => Organization.Restore(id));
                if (threadExited) return;
                ReconcileOrganization(new[] { item });
                Report(item.Status == "restored" ? "已恢复到原路径。" : item.Error);
            }
            catch (Exception error) { if (!threadExited) Report(error.Message); throw; }
            finally { organizing = false; }
        }

        private async void RecoverOrganization()
        {
            organizing = true;
            try
            {
                var history = await System.Threading.Tasks.Task.Run(() => { Organization.Recover(); return Organization.Read(); });
                if (!threadExited) ReconcileOrganization(history);
            }
            catch (Exception error) { if (!threadExited) Report(error.Message); }
            finally { organizing = false; }
        }

        private void ReconcileOrganization(IEnumerable<OrganizedItem> records)
        {
            var receipts = records.Where(item => !item.LayoutSynced &&
                (item.Status == "moved" || item.Status == "restored")).ToArray();
            if (receipts.Length == 0) return;
            var next = LocalJson.Copy(Store.State);
            var tabs = next.Tabs().ToDictionary(tab => tab.Id);
            var refs = new HashSet<string>(tabs.Values.SelectMany(tab => tab.Items), StringComparer.OrdinalIgnoreCase);
            bool changed = false;
            foreach (var item in receipts)
            {
                if (item.Status == "restored")
                {
                    if (refs.Remove(item.Destination))
                    {
                        next.Release(new[] { item.Destination });
                        changed = true;
                    }
                    continue;
                }
                GridTab tab;
                if (item.Mapped || !tabs.TryGetValue(item.Tab, out tab) || !tab.AcceptsReferences ||
                    refs.Contains(item.Destination) || (!File.Exists(item.Destination) && !Directory.Exists(item.Destination)) ||
                    File.Exists(item.Source) || Directory.Exists(item.Source))
                    continue;
                next.Release(new[] { item.Source });
                next.Attach(item.Tab, new[] { item.Destination });
                refs.Add(item.Destination);
                changed = true;
            }
            if (changed) Store.Save(next, false);
            Organization.MarkLayoutSynced(receipts);
            Render();
            manager.RefreshState();
        }

        internal void Post(Action action)
        {
            if (!threadExited)
                manager.BeginInvoke(new Action(() => { if (!threadExited) action(); }));
        }

        internal void RefreshAfterSettings()
        {
            Render();
            foreach (var popup in Application.OpenForms.OfType<GridSearch>())
            {
                popup.ApplyTheme();
                popup.RefreshSources();
            }
            manager.RefreshState();
        }

        internal void RecoverLayout(string action, string expected)
        {
            Store.Recover(action, expected);
            if (Store.NeedsRecovery) return;
            if (!Isolated) owner.ReplaceShortcut(true, Options.SearchShortcut, true, null);
            Status = action == "layout-reload" ? "已重新读取格子布局，格子已暂停" : "已恢复布局，格子已暂停";
            if (File.Exists(Path.Combine(root, "organization-history.json"))) RecoverOrganization();
            RefreshAfterSettings();
        }

        internal ToolStripMenuItem MenuItem(string title, Action action)
        {
            return GridLook.Item(title, () => Post(action));
        }

        internal void Group(string tab, IEnumerable<string> paths, string before = null, string[] displayOrder = null)
        {
            var valid = paths.ToArray();
            if (valid.Any(path => !TestPath(path) || !References.Displayable(path)))
            {
                Report(References.Unavailable);
                return;
            }
            if (valid.Length != 0)
                Edit(state => state.Attach(tab, valid, before, displayOrder), true);
        }

        internal void Edit(Action<GridState> change, bool undo = false)
        {
            try
            {
                Store.Change(change, undo);
                Render();
                manager.RefreshState();
                if (IsPreview && Store.State.Boxes.Count == 0)
                    ShowManager();
            }
            catch (Exception error) { Report(error.Message); }
        }

        internal void Undo()
        {
            try
            {
                if (Store.Undo())
                {
                    Render();
                    manager.RefreshState();
                }
            }
            catch (Exception error) { Report(error.Message); }
        }

        internal void Report(string message)
        {
            Status = message;
            manager.RefreshState();
        }

        internal void Import(string filename)
        {
            try
            {
                Store.ApplyLayout(GridStore.ReadLayout(filename));
                Render();
                manager.RefreshState();
            }
            catch (Exception error) { Report(error.Message); }
        }

        internal void Export(string filename)
        {
            try { Store.Export(filename); Report("已导出本地格子布局"); }
            catch (Exception error) { Report(error.Message); }
        }

        internal void Open(string path)
        {
            if (!(TestPath(path) || (!Isolated && path.StartsWith("::{") &&
                icons.Any(item => References.Equal(item.Id, path)))))
                return;
            try
            {
                var command = path.StartsWith("::{") ? new ProcessStartInfo("explorer.exe", "shell:" + path) : new ProcessStartInfo(path);
                command.UseShellExecute = true;
                Process.Start(command);
            }
            catch (Exception error) { Report(error.Message); }
        }

        internal void Reveal(string path)
        {
            if (!TestPath(path))
                return;
            try
            {
                Process.Start(new ProcessStartInfo("explorer.exe", "/select,\"" + path + "\"") { UseShellExecute = true });
            }
            catch (Exception error) { Report(error.Message); }
        }

        internal void Place(GridBox box, Rectangle rectangle)
        {
            if (topology != Topology()) return;
            string primary = Native.MonitorId(Screen.PrimaryScreen);
            var position = PositionForBounds(box, rectangle, primary);
            Edit(state => state.Place(topology, box.Id, position, primary));
        }

        private GridPosition PositionForRenderer(GridBox box, Rectangle rectangle)
        {
            if (topology != Topology())
                throw new InvalidOperationException("显示器已变更，请重新调整格子位置。");
            var screens = Screens();
            var screen = BoundScreen(box, screens) ?? Screen.FromPoint(new Point(rectangle.Left + rectangle.Width / 2,
                rectangle.Top + Math.Min(rectangle.Height / 2, 28)));
            var work = screen.WorkingArea;
            int width = Math.Max(144, Native.Unscale(screen, rectangle.Width));
            int height = Math.Max(80, Native.Unscale(screen, rectangle.Height));
            return new GridPosition {
                Monitor = Native.MonitorId(screen), Width = width, Height = height,
                X = Fraction(rectangle.Left - work.Left, work.Width - Native.Scale(screen, width)),
                Y = Fraction(rectangle.Top - work.Top, work.Height - Native.Scale(screen, height))
            };
        }

        private static Screen BoundScreen(GridBox box, Screen[] screens)
        {
            if (box.BoundMonitor == "@primary") return screens.FirstOrDefault(screen => screen.Primary);
            return box.BoundMonitor == null ? null : screens.FirstOrDefault(screen => Native.MonitorId(screen) == box.BoundMonitor);
        }

        internal GridDisplayInfo[] DisplayChoices()
        {
            return Screens().Select((screen, index) => new GridDisplayInfo {
                Id = Native.MonitorId(screen), Primary = screen.Primary,
                Screen = screen, Work = screen.WorkingArea, Scale = Native.Scale(screen, 100),
                X = screen.Bounds.Left, Y = screen.Bounds.Top, Width = screen.Bounds.Width, Height = screen.Bounds.Height,
                Name = "显示器 " + (index + 1) + " · " + screen.Bounds.Width + " × " + screen.Bounds.Height +
                    (screen.Primary ? "（主屏）" : "")
            }).ToArray();
        }

        internal GridRenderBox[] DisplayPlan(GridDisplayInfo[] displays)
        {
            return GridLayout.Place(Store.State, displays, Topology(), new Dictionary<string, Rectangle>(initialBounds),
                Options.OfflineDisplay);
        }

        internal string[][] CapsuleGroups(GridRenderBox[] plan)
        {
            var state = Store.State;
            string placement;
            state.Preferences.TryGetValue("WidgetCapsuleBarPlacement", out placement);
            bool vertical = placement == "Left" || placement == "Right" ||
                ((placement == null || placement == "Floating") && state.CapsuleBar == "Vertical");
            var order = state.CapsuleOrder;
            return plan.Where(item => state.InCapsuleBar(item.Box)).GroupBy(item => item.Display.Id)
                .Select(group => group.OrderBy(item => order.Contains(item.Box.Id) ? order.IndexOf(item.Box.Id) : int.MaxValue)
                    .ThenBy(item => vertical ? item.Y : item.X).Select(item => item.Box.Id).ToArray()).ToArray();
        }

        internal void ArrangeDisplays(bool bind)
        {
            string profile = Topology();
            var plan = GridLayout.Place(Store.State, DisplayChoices(), profile, initialBounds, Options.OfflineDisplay, !bind);
            if (!plan.Any(item => !item.Box.Hidden && !item.Offline && (bind || !item.Box.LocksPosition)))
                throw new InvalidOperationException("没有可调整位置的格子。");
            if (profile != Topology()) throw new InvalidOperationException("显示器已变化，请刷新后重试。");
            Store.Change(state => GridLayout.Save(state, plan, profile, bind), true);
            RefreshAfterSettings();
        }

        private GridPosition PositionForBounds(GridBox box, Rectangle rectangle, string primary)
        {
            var screen = Screen.FromPoint(new Point(rectangle.Left + rectangle.Width / 2,
                rectangle.Top + Math.Min(rectangle.Height / 2, 28)));
            Rectangle work = screen.WorkingArea;
            int snap = Native.Scale(screen, 10);
            int x = Math.Max(work.Left, Math.Min(rectangle.Left, work.Right - rectangle.Width));
            int y = Math.Max(work.Top, Math.Min(rectangle.Top, work.Bottom - rectangle.Height));
            if (x - work.Left < snap) x = work.Left;
            if (y - work.Top < snap) y = work.Top;
            if (work.Right - x - rectangle.Width < snap) x = Math.Max(work.Left, work.Right - rectangle.Width);
            if (work.Bottom - y - rectangle.Height < snap) y = Math.Max(work.Top, work.Bottom - rectangle.Height);
            foreach (var surface in surfaces.Where(item => item.Box.Id != box.Id))
            {
                var other = surface.ScreenBounds;
                if (Math.Abs(x - other.Right) < snap && y < other.Bottom && y + rectangle.Height > other.Top)
                    x = other.Right;
                if (Math.Abs(y - other.Bottom) < snap && x < other.Right && x + rectangle.Width > other.Left)
                    y = other.Bottom;
            }
            x = Math.Max(work.Left, Math.Min(x, work.Right - rectangle.Width));
            y = Math.Max(work.Top, Math.Min(y, work.Bottom - rectangle.Height));
            var prior = Store.State.Position(topology, box.Id, Screens().Select(Native.MonitorId),
                Store.State.PrimaryPositions(primary));
            int height = box.Collapsed ? prior == null ? 255 : prior.Height : Native.Unscale(screen, rectangle.Height);
            return new GridPosition {
                Monitor = Native.MonitorId(screen), X = Fraction(x - work.Left, work.Width - rectangle.Width),
                Y = Fraction(y - work.Top, work.Height - Native.Scale(screen, height)),
                Width = Math.Max(144, Native.Unscale(screen, rectangle.Width)), Height = Math.Max(80, height)
            };
        }

        private static double Fraction(int value, int total)
        {
            return Math.Max(0, Math.Min(1, (double)value / Math.Max(1, total)));
        }

        private static Screen[] Screens() { return Screen.AllScreens; }

        private static string Topology()
        {
            var topology = string.Join("|", Screens().Select(screen => Native.MonitorId(screen) + ":" + screen.Bounds +
                ":" + screen.WorkingArea + ":" + Native.Scale(screen, 100) + ":" + screen.Primary)
                .OrderBy(entry => entry, StringComparer.Ordinal));
            using (var hash = SHA256.Create())
                return Convert.ToBase64String(hash.ComputeHash(Encoding.UTF8.GetBytes(topology)));
        }

        private void Render(bool filesOnly = false)
        {
            if (rebuilding)
                return;
            rebuilding = true;
            try
            {
                if (settingsRenderer != null && !settingsRenderer.Exited)
                    settingsRenderer.PublishSettings(Store.State, Isolated, displays: DisplayChoices());
                foreach (var surface in surfaces) surface.Dispose();
                surfaces.Clear();
                string currentTopology = Topology();
                if (currentTopology != topology) initialBounds.Clear();
                topology = currentTopology;
                if (!enabled && shell == null)
                {
                    ClearSurfaces();
                    if (renderer != null)
                        renderer.Publish(new GridRenderBox[0], new string[0], false);
                    return;
                }
                IntPtr parent = shell == null ? IntPtr.Zero : shell.Parent;
                if (shell != null && tracked.AutoSort != Store.State.AutoSort)
                {
                    // 启用瞬间重新取清单，关闭期间及上次目录通知后出现的文件不参与自动整理。
                    if (Store.State.AutoSort) icons = ShellDesktop.Files();
                    tracked.Reset(icons, Store.State.AutoSort);
                }
                tracked.Complete(Store.State.Tabs().SelectMany(tab => tab.Items));
                var desktop = shell == null ? null : new HashSet<string>(ShellDesktop.Folders(), StringComparer.OrdinalIgnoreCase);
                var excluded = desktop == null ? null : DesktopFolderView.Exclusions(Store.State.Tabs(), desktop, icons);
                var displays = DisplayChoices();
                var projections = renderer == null ? null : new List<GridRenderBox>();
                foreach (var item in GridLayout.Place(Store.State, displays, topology, initialBounds, Options.OfflineDisplay))
                {
                    if (item.Box.Hidden) continue;
                    if (projections != null)
                        projections.Add(item);
                    else
                    {
                        var surface = new GridSurface(this, item.Box);
                        surfaces.Add(surface);
                        surface.PrepareGrid(parent, item.Display.Screen, new Rectangle(item.X, item.Y, item.Width, item.Height));
                    }
                }
                if (renderer != null)
                {
                    // 暂时消失的桌面快捷方式只从当前画面移除，不清除布局中的引用。
                    var references = Store.State.Tabs().SelectMany(tab => tab.Items)
                        .Where(path => desktop == null || !desktop.Contains(Path.GetDirectoryName(path)));
                    var files = icons.Select(item => item.Id).Concat(references).Where(TestPath);
                    if (filesOnly)
                        renderer.PublishDesktopFiles(files, excluded, confirmedExclusions);
                    else
                        renderer.Publish(projections, files, enabled && !QuickHidden,
                            Store.State.DefaultCollapseMode, displays, Store.State.CapsuleBar,
                            Store.State.CapsuleSpacing, Store.State.CoordinatedMove, Store.State.StackRules.ToArray(),
                            Store.State.Preferences, Store.State.CapsuleOrder.ToArray(), excluded, confirmedExclusions);
                }
                // 先应答文件拖放，再与可能仍在拖放循环里的 Windows 文件视图交接。
                if (enabled && excluded != null && lease != null) UpdateDesktopFilter(excluded);
                if (enabled && !QuickHidden)
                    foreach (var item in surfaces) item.ShowSurface();
            }
            finally { rebuilding = false; }
        }

        private void ClearSurfaces()
        {
            CloseDesktopFilter(false);
            foreach (var surface in surfaces) surface.Dispose();
            surfaces.Clear();
        }

        private void CloseRenderer()
        {
            if (renderer == null)
                return;
            renderer.Dispose();
            renderer = null;
        }

        private void ExitAfterHistoryCloses()
        {
            // 等 ShowDialog 的消息循环退出后，再释放它的所有者。
            if (!manager.DismissOrganizationHistory())
                ExitThread();
        }

        protected override void ExitThreadCore()
        {
            if (threadExited)
                return;
            threadExited = true;
            timer.Stop();
            StopWatchingFiles();
            ClearSurfaces();
            CloseRenderer();
            if (settingsRenderer != null) settingsRenderer.Dispose();
            settingsRenderer = null;
            owner.ReplaceShortcut(true, "", false, null);
            owner.ReplaceShortcut(false, "", false, null);
            owner.DestroyHandle();
            manager.Dispose();
            timer.Dispose();
            base.ExitThreadCore();
        }

    }

    internal sealed class GridControlWindow : NativeWindow
    {
        private readonly Action search, visibility;
        private int searchId, visibilityId;
        internal bool WallpaperChanged, Resumed;
        internal bool SearchRegistered { get { return searchId != 0; } }
        internal bool VisibilityRegistered { get { return visibilityId != 0; } }

        internal GridControlWindow(Action search, Action visibility)
        {
            this.search = search;
            this.visibility = visibility;
            CreateHandle(new CreateParams { Caption = "SoulDesk Desktop Grid Controller" });
        }

        // 先试注册，保存成功才释放原按键。暂停时只测试显隐快捷键，不长期占用。
        internal bool ReplaceShortcut(bool forSearch, string value, bool active, Action save)
        {
            int old = forSearch ? searchId : visibilityId;
            int candidate = forSearch ? 1 : 2;
            if (candidate == old) candidate += 2;
            if (value.Length > 0)
            {
                uint modifiers, key;
                if (!GridLocalOptions.ParseShortcut(value, out modifiers, out key) ||
                    !Native.RegisterHotKey(Handle, candidate, modifiers, key)) return false;
            }
            else candidate = 0;
            try
            {
                if (save != null) save();
                if (old != 0) Native.UnregisterHotKey(Handle, old);
                int registered = active ? candidate : 0;
                if (forSearch) searchId = registered; else visibilityId = registered;
                if (active) candidate = 0;
                return true;
            }
            finally { if (candidate != 0) Native.UnregisterHotKey(Handle, candidate); }
        }

        protected override void WndProc(ref Message message)
        {
            // WM_POWERBROADCAST 的自动唤醒和用户唤醒可能连续到达，留到下一次心跳处理。
            if (message.Msg == 0x0218 && (message.WParam == new IntPtr(0x12) || message.WParam == new IntPtr(7)))
                Resumed = true;
            // 桌面背景或系统颜色改变。仅标记，合并同一轮通知后再读取一次。
            if (message.Msg == 0x15 || (message.Msg == 0x1A && message.WParam == new IntPtr(0x14)))
                WallpaperChanged = true;
            if (message.Msg == 0x0312)
            {
                if (searchId != 0 && message.WParam == new IntPtr(searchId)) search();
                if (visibilityId != 0 && message.WParam == new IntPtr(visibilityId)) visibility();
            }
            base.WndProc(ref message);
        }
    }
}
