using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Ports;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Automation;
using System.Windows.Forms;
using Microsoft.Win32;
using SoulDesk.DesktopGrid;

internal static partial class GridAcceptance
{
    private static readonly string GuestRoot = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "SoulDeskGridProductLab");
    private static string Clicked { get { return Path.Combine(GuestRoot, "clicked.txt"); } }
    private static readonly string[] Cases = { "normal-exit", "forced-end", "ui-hang", "explorer-restart" };

    [STAThread]
    private static int Main(string[] args)
    {
        try
        {
            if (args.Length == 2 && args[0] == "--model")
            {
                VerifyModel(Path.GetFullPath(args[1]));
                VerifyGridClock();
                VerifySharedPrimary(Path.Combine(Path.GetFullPath(args[1]), "shared-primary"));
                VerifyRendererModel(Path.Combine(Path.GetFullPath(args[1]), "renderer"));
                VerifyDropHandoff(Path.Combine(Path.GetFullPath(args[1]), "drop-handoff"));
                VerifyLargeGrid(Path.Combine(Path.GetFullPath(args[1]), "large-grid"));
                VerifyAutoSortRetry(Path.Combine(Path.GetFullPath(args[1]), "retry-sort"));
                VerifyWallpaperMonitors();
                VerifyShellIdentity(Path.Combine(Path.GetFullPath(args[1]), "shell-identity"));
                VerifyOrganization(Path.Combine(Path.GetFullPath(args[1]), "organization"));
                VerifyHostedActions(Path.Combine(Path.GetFullPath(args[1]), "hosted"));
                Console.WriteLine("PASS grid model, sleep clock, shared primary layout, hosted actions, categories, shortcuts, reference order, desktop drop handoff, file exclusions, timed backup, undo, placement, search, renderer ownership, locked replies, large layout, auto-sort retry");
                return 0;
            }
            if (args.Length == 2 && args[0] == "--native-folder")
            {
                Native.DpiAware();
                Application.EnableVisualStyles();
                VerifyNativeFolder(Path.Combine(Path.GetFullPath(args[1]), "shell-" + Guid.NewGuid().ToString("N")));
                Console.WriteLine("PASS Windows folder view, file menus, auto arrange, shell filtering and refresh");
                return 0;
            }
            if (args.Length == 2 && args[0] == "--surface")
            {
                LaunchPrivateDesktop(Path.GetFullPath(args[1]));
                Console.WriteLine("PASS isolated native desktop handoff, grid surfaces, link drop, collapse, tabs, mapped folder, search, import");
                return 0;
            }
            if (args.Length == 3 && args[0] == "--package")
            {
                LaunchPrivateDesktop(Path.GetFullPath(args[2]), Path.GetFullPath(args[1]));
                Console.WriteLine("PASS packaged preview launch, sample grids, relaunch, closing and isolation");
                return 0;
            }
            if (args.Length == 3 && args[0] == "--winui-surface")
            {
                LaunchPrivateDesktop(Path.GetFullPath(args[2]), Path.GetFullPath(args[1]), winui: true);
                Console.WriteLine("PASS isolated wake recovery, WinUI menus, Shell multi-file drop, reference order, F5 reuse, quick hide, placement, capsule order and shutdown");
                return 0;
            }
            if (args.Length >= 3 && args[0] == "--surface-child")
            {
                var name = new StringBuilder(128);
                uint required;
                Require(GetUserObjectInformation(GetThreadDesktop(GetCurrentThreadId()), 2, name, 256, out required) &&
                    name.ToString() == args[2] && args[2].StartsWith("SoulDeskGridTest-"), "测试进程的桌面身份错误");
                if (args.Length == 5 && args[3] == "--winui")
                    VerifyWinUISurface(Path.GetFullPath(args[1]), Path.GetFullPath(args[4]));
                else if (args.Length == 4)
                    VerifyPreviewPackage(Path.GetFullPath(args[3]), Path.GetFullPath(args[1]));
                else
                    VerifySurfaces(Path.GetFullPath(args[1]));
                LocalJson.Write(Path.Combine(args[1], "surface-pass.json"), new { passed = true });
                return 0;
            }
            VerifyGuestIdentity();
            Directory.CreateDirectory(GuestRoot);
            if (args.Length == 1 && args[0] == "--clicked")
            {
                File.WriteAllText(Clicked, DateTime.UtcNow.ToString("o"));
                return 0;
            }
            Native.DpiAware();
            if (args.Length == 2 && args[0] == "--search-backends")
                return VerifySearchBackends(Path.GetFullPath(args[1]));
            if (args.Length == 2 && args[0] == "--host-preview")
                return VerifyHostPreview(Path.GetFullPath(args[1]));
            if (args.Length == 2 && args[0] == "--installed-host")
                return VerifyInstalledHost(Path.GetFullPath(args[1]));
            if (args.Length == 3 && args[0] == "--installed-host-mixed")
                return VerifyInstalledMixedDisplayHost(Path.GetFullPath(args[1]), Path.GetFullPath(args[2]));
            if (args.Length == 2 && args[0] == "--display-topology")
                return VerifyDisplayTopology(Path.GetFullPath(args[1]));
            if (args.Length == 2 && args[0] == "--display-existing")
                return VerifyDisplayTopology(null, args[1]);
            string displayDriver = null;
            bool mixedDisplay = args.Length == 2 && args[0] == "--renderer-display-mixed";
            if (args.Length == 2 && (args[0] == "--renderer-display" || mixedDisplay))
            {
                displayDriver = Path.GetFullPath(args[1]);
                args = new[] { "--renderer-recovery", "--case", mixedDisplay ? "renderer-display-mixed" : "renderer-display" };
            }
            Trace("GRID_GUEST_READY");
            string executable = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "desktop-grid.exe");
            Require(File.Exists(executable), "桌面格子产品二进制不存在");
            bool externalPointer = args.Contains("--external-pointer");
            args = args.Where(arg => arg != "--external-pointer").ToArray();
            string renderer = null;
            if (args.Contains("--renderer-recovery"))
            {
                renderer = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "desktop-grid-winui", "SoulDeskGridWinUI.exe");
                Require(File.Exists(renderer), "缺少已构建的 WinUI 格子");
                args = args.Where(arg => arg != "--renderer-recovery").ToArray();
            }
            string document, shortcut;
            PrepareDesktopFixtures(out document, out shortcut);
            Wait(() => ReadIcons(document, shortcut) != null, 45000, "访客测试项目不可见");
            string fingerprint = Fingerprint(document, shortcut);
            var results = new List<object>();
            bool passed = true;
            string[] available = renderer == null ? Cases : Cases.Concat(new[]
                { "renderer-end", "renderer-hang", "renderer-tabs", "renderer-placement", "renderer-compact-placement",
                    "renderer-group", "renderer-advanced", "renderer-shortcut-edge" }).ToArray();
            if (displayDriver != null)
                available = available.Concat(new[] { mixedDisplay ? "renderer-display-mixed" : "renderer-display" }).ToArray();
            bool casesSpecified = args.Length >= 2 && args[0] == "--case";
            string[] selected = casesSpecified
                ? available.Where(scenario => args.Skip(1).Contains(scenario)).ToArray() : available;
            Require(!casesSpecified || selected.Length == args.Length - 1, "未知或重复的故障用例");
            Require(!externalPointer || renderer != null && selected.SequenceEqual(new[] { "renderer-placement" }),
                "外部指针仅用于隔离格子的单项拖动测试");
            string digest;
            string rendererDigest = null;
            using (var hash = SHA256.Create())
            {
                digest = BitConverter.ToString(hash.ComputeHash(File.ReadAllBytes(executable))).Replace("-", "");
                if (renderer != null)
                    rendererDigest = BitConverter.ToString(hash.ComputeHash(
                        File.ReadAllBytes(Path.ChangeExtension(renderer, ".dll")))).Replace("-", "");
            }
            var serializer = new JavaScriptSerializer();
            foreach (string scenario in selected)
            {
                Trace("GRID_CASE_BEGIN " + scenario);
                try
                {
                    bool casePassed;
                    results.Add(Scenario(scenario, executable, document, shortcut, fingerprint, renderer, externalPointer,
                        displayDriver, out casePassed));
                    if (casePassed)
                        Trace("GRID_CASE_PASS " + scenario);
                    else
                    {
                        passed = false;
                        Trace("GRID_CASE_FAIL " + scenario + " 未分组图标的位置或点击检查失败");
                    }
                }
                catch (Exception error)
                {
                    passed = false;
                    results.Add(new { scenario, passed = false, error = error.ToString() });
                    Trace("GRID_CASE_FAIL " + scenario + " " + error.Message);
                }
                Trace("GRID_CASE_REPORT " + serializer.Serialize(new { productSha256 = digest, rendererSha256 = rendererDigest,
                    result = results.Last() }));
            }
            var report = new { passed, actualExplorer = true, isolatedGuest = true, productSha256 = digest,
                rendererSha256 = rendererDigest, results };
            LocalJson.Write(Path.Combine(GuestRoot, "product-report.json"), report);
            Trace("GRID_REPORT " + serializer.Serialize(report));
            return passed ? 0 : 1;
        }
        catch (Exception error)
        {
            Console.Error.WriteLine(error.ToString());
            if (args.Length >= 3 && args[0] == "--surface-child")
            {
                Directory.CreateDirectory(args[1]);
                File.WriteAllText(Path.Combine(args[1], "surface-error.txt"), error.ToString());
            }
            if (Environment.MachineName == "SD-ICON-VM") Trace("GRID_ERROR " + error);
            return 1;
        }
    }

    private static void VerifyGuestIdentity()
    {
        Require(Environment.MachineName == "SD-ICON-VM" && Environment.UserName == "ExplorerLab" &&
            (string)Registry.GetValue(@"HKEY_LOCAL_MACHINE\HARDWARE\DESCRIPTION\System\BIOS", "SystemProductName", null) ==
            "SoulDesk-Icon-Lab" && File.Exists(@"C:\SoulDeskLab\SOULDESK.LAB") &&
            File.ReadAllText(@"C:\SoulDeskLab\SOULDESK.LAB").Trim() == "SoulDeskExplorerIsolationLab-v1",
            "故障注入仅限之前配置的隔离访客");
    }

    private static int VerifySearchBackends(string tools)
    {
        string directory = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments), "SoulDeskGridSearchQA");
        Directory.CreateDirectory(directory);
        string fixture = Path.Combine(directory, "SoulDeskIndexFixture_检索.txt");
        File.WriteAllText(fixture, "isolated index probe");
        string program = Path.Combine(tools, "Everything.exe");
        string es = Path.Combine(tools, "es.exe");
        string ini = Path.Combine(tools, "Everything.ini");
        File.WriteAllLines(ini, new[] { "[Everything]", "app_data=0", "run_as_admin=0", "run_in_background=1",
            "show_tray_icon=0", "check_for_updates_on_startup=0", "folders=" + directory,
            "auto_include_fixed_volumes=0", "auto_include_removable_volumes=0", "auto_include_remote_volumes=0" },
            Encoding.ASCII);

        bool windows = false, everything = false, fallback = false;
        string windowsNote = null, everythingNote = null;
        string cliDiagnostic = null;
        var watch = Stopwatch.StartNew();
        using (var indexer = Process.Start(new ProcessStartInfo(program, "-startup")
        {
            WorkingDirectory = tools, UseShellExecute = false, CreateNoWindow = true
        }))
        {
            while (!(windows && everything) && watch.ElapsedMilliseconds < 115000)
            {
                if (!windows)
                {
                    var rows = SearchIndex.Find("SoulDeskIndexFixture_", new string[0], false, true, null);
                    windows = rows.Items.Any(item => References.Equal(item.Path, fixture));
                    windowsNote = rows.Note;
                }
                if (!everything)
                {
                    var rows = SearchIndex.Find("检索", new string[0], false, false, es);
                    everything = rows.Items.Any(item => References.Equal(item.Path, fixture));
                    everythingNote = rows.Note;
                }
                if (!(windows && everything)) Thread.Sleep(1400);
            }
            if (!everything)
                cliDiagnostic = ReadEverythingDiagnostic(es, indexer);
            using (var stop = Start(program, "-exit")) stop.WaitForExit(3000);
            var local = SearchIndex.Find("检索", new[] { fixture }, false, false, Path.Combine(tools, "missing-es.exe"));
            fallback = local.Note != null && local.Items.Any(item => References.Equal(item.Path, fixture));
        }
        string service;
        try { using (var search = new System.ServiceProcess.ServiceController("WSearch")) service = search.Status.ToString(); }
        catch (InvalidOperationException) { service = "Unavailable"; }
        var report = new { windowsIndex = windows, everythingCli = everything, localFallback = fallback, windowsNote, everythingNote, cliDiagnostic,
            windowsSearchService = service, elapsedMs = watch.ElapsedMilliseconds };
        LocalJson.Write(Path.Combine(GuestRoot, "search-qa.json"), report);
        Trace("GRID_SEARCH_REPORT " + new JavaScriptSerializer().Serialize(report));
        return windows && everything && fallback ? 0 : 1;
    }

    private static string ReadEverythingDiagnostic(string es, Process indexer)
    {
        string state = indexer.HasExited ? "indexer exit=" + indexer.ExitCode : "indexer alive";
        using (var process = Process.Start(new ProcessStartInfo(es, "-timeout 9000 -n 3 SoulDeskIndexFixture_")
        {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true, RedirectStandardError = true
        }))
        {
            var text = process.StandardOutput.ReadToEndAsync();
            var error = process.StandardError.ReadToEndAsync();
            if (!process.WaitForExit(20000))
            {
                process.Kill();
                return state + "; ES timed out";
            }
            string message = text.Result.Trim() + " " + error.Result.Trim();
            return state + "; ES exit=" + process.ExitCode + " · " + message.Substring(0, Math.Min(240, message.Length));
        }
    }

    private static int VerifyHostPreview(string executable)
    {
        string root = Path.Combine(GuestRoot, "desktop-integration-grid-" + Guid.NewGuid().ToString("N"));
        var paths = Path.Combine(root, "desktop-grid");
        Directory.CreateDirectory(Path.Combine(paths, "fixtures"));
        File.WriteAllText(Path.Combine(root, "isolated-test-data.marker"), "SoulDesk grid preview laboratory");
        File.WriteAllText(Path.Combine(paths, "fixtures", "验收文档.txt"), "isolated test document");
        using (var blocked = Start(executable, ""))
            Require(blocked.WaitForExit(12000) && blocked.ExitCode == 2, "体验版没有拒绝普通启动");

        var shell = ShellDesktop.Find();
        Require(shell != null && Native.IsWindowVisible(shell.View.Hwnd), "隔离访客的原生桌面未就绪");
        string childFingerprint = null;
        bool settings = false, tray = false, closedFromTitle = false;
        using (var preview = Start(executable, "--desktop-grid-preview \"" + root + "\" --show"))
        {
            try
            {
                Trace("GRID_HOST_PREVIEW_BEGIN");
                var window = WaitForWindow(preview.Id, "SoulDesk", 65000);
                var setup = AutomationElement.FromHandle(window);
                ClickNamed(setup, "设置");
                ClickNamed(setup, "打开格子管理");
                int gridOwner;
                IntPtr gridWindow = WaitForGridManager(root, out gridOwner);
                Require(Native.IsWindowVisible(shell.View.Hwnd) && new Recovery(paths).Current() == null,
                    "体验入口发起了真实 Explorer 接管");
                using (var hash = SHA256.Create())
                using (var child = Process.GetProcessById(gridOwner))
                {
                    childFingerprint = BitConverter.ToString(hash.ComputeHash(File.ReadAllBytes(child.MainModule.FileName))).Replace("-", "");
                    settings = true;
                    Trace("GRID_HOST_SETTINGS_PASS");
                    PostMessage(gridWindow, 0x0112, new IntPtr(0xF060), IntPtr.Zero);
                    closedFromTitle = child.WaitForExit(45000);
                }
                Require(closedFromTitle, "格子窗口关闭后未退出");
                Trace("GRID_HOST_CLOSE_PASS");
                ClickTrayItem();
                gridWindow = WaitForGridManager(root, out gridOwner);
                tray = true;
                Trace("GRID_HOST_TRAY_PASS");
                PostMessage(gridWindow, 0x0112, new IntPtr(0xF060), IntPtr.Zero);
            }
            catch (Exception error)
            {
                Trace("GRID_HOST_PREVIEW_FAIL " + error.Message);
            }
            finally
            {
                // 只结束本次由验收程序启动的访客体验进程。
                if (!preview.HasExited) preview.Kill();
            }
        }
        var report = new { settings, tray, closedFromTitle, childFingerprint, isolated = true,
            originalExplorerVisible = Native.IsWindowVisible(shell.View.Hwnd), explorerLeaseCreated = new Recovery(paths).Current() != null };
        LocalJson.Write(Path.Combine(GuestRoot, "host-preview-qa.json"), report);
        Trace("GRID_HOST_REPORT " + new JavaScriptSerializer().Serialize(report));
        return settings && tray ? 0 : 1;
    }

    private static int VerifyInstalledHost(string installer)
    {
        string data = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "local.souldesk.grid.qa");
        string root = Path.Combine(data, "desktop-grid");
        var recovery = new Recovery(root);
        var previous = recovery.Current();
        Require(previous == null || recovery.Signaled("done", previous.Token), "隔离测试盘仍有未结束的格子会话");
        string renderer;
        string executable = InstallGridHost(installer, out renderer);
        string document, shortcut;
        PrepareDesktopFixtures(out document, out shortcut);
        var store = new GridStore(root);
        store.Change(state =>
        {
            var box = state.Boxes.Count == 0 ? state.Add("安装包格子验收", null) : state.Boxes.Single();
            Require(box.Current().Name == "安装包格子验收" || box.Current().Name == "安装包导入验收",
                "验收目录中的格子来源不匹配");
            box.Current().Name = "安装包格子验收";
            box.Collapsed = true;
            state.Release(new[] { document, shortcut });
        });
        string original = Fingerprint(document, shortcut);
        List<DesktopItem> baseline = null;
        Wait(() => (baseline = ReadIcons(document, shortcut)) != null, 20000, "安装后无法读取测试桌面坐标");
        using (var host = Start(executable, "--show"))
        {
            try
            {
                var main = WaitForWindow(host.Id, "SoulDesk · 设置", 65000);
                ClickGridSetting(main, "格子管理");
                Trace("GRID_INSTALLED_HOST_MANAGER_READY");
                var startup = Stopwatch.StartNew();
                var lease = EnableInstalledGrid(main, root, recovery, previous);
                int productPid = lease.Owner.Pid;
                IntPtr grid = VerifyActiveRenderer(root, renderer, lease);
                long startupMs = startup.ElapsedMilliseconds;
                Trace("GRID_INSTALLED_HOST_ENABLED");
                PostMessage(main, 0x10, IntPtr.Zero, IntPtr.Zero);
                Wait(() => !Native.IsWindowVisible(main), 10000, "宿主设置窗口尚未收起");
                Point position = CenterIcon(baseline[1].NativeBounds);
                Wait(() => ShellIcon(productPid, shortcut, position) != null, 8000, "安装版未保留未分组图标的鼠标位置");
                DoubleClickAndCheck(position, "安装版接管后");
                VerifyRendererGestures(root, productPid, lease.Renderer.Pid, grid,
                    document, CenterIcon(baseline[0].NativeBounds), shortcut, position);
                VerifyInstalledGridSearch(productPid, shortcut);
                ClickTrayItem();
                main = WaitForWindow(host.Id, "SoulDesk · 设置", 20000);
                VerifyInstalledGridBackup(main, productPid, root, document, shortcut);
                var restoring = Stopwatch.StartNew();
                ClickTrayItem("恢复 Windows 桌面图标");
                List<DesktopItem> restored = null;
                Wait(() => (restored = ReadIcons(document, shortcut)) != null && recovery.Signaled("done", lease.Token),
                    15000, "安装版托盘操作后原生桌面未恢复", () => Error(root));
                long recoveryMs = restoring.ElapsedMilliseconds;
                Require(CenterIcon(restored[0].NativeBounds) == CenterIcon(baseline[0].NativeBounds) &&
                    CenterIcon(restored[1].NativeBounds) == position && Fingerprint(document, shortcut) == original,
                    "安装版拖放改变了测试文件的坐标、内容或属性");
                Wait(() => HitPid(position) == lease.Desktop.Pid, 7000, "恢复后实际鼠标未命中 Explorer");
                DoubleClickAndCheck(position, "安装版还原原生图标后");
                ClickTrayItem("退出 SoulDesk");
                Require(host.WaitForExit(25000) && host.ExitCode == 0, "安装版未从托盘正常退出");
                var report = new
                {
                    passed = true, isolatedGuest = true, installed = true, actualExplorer = true,
                    settingsOpenedGrid = true, trayRestoredIcons = true, trayExitedHost = true,
                    mouseCollapseAndFileAndShortcutDrop = true, unchangedPathsAndCoordinates = true,
                    globalShortcutSearchOpenedLink = true, localExportAndImport = true,
                    startupMs, recoveryMs,
                    setupSha256 = Digest(installer), rendererSha256 = Digest(Path.ChangeExtension(renderer, ".dll"))
                };
                Trace("GRID_INSTALLED_HOST_REPORT " + new JavaScriptSerializer().Serialize(report));
                return 0;
            }
            finally
            {
                try { recovery.RequestRestore(); }
                finally { if (!host.HasExited) host.Kill(); }
            }
        }
    }

    private static string InstallGridHost(string installer, out string renderer)
    {
        VerifyGuestIdentity();
        Require(installer.StartsWith(@"C:\SoulDeskLab\GridQAHost\", StringComparison.OrdinalIgnoreCase) &&
            File.Exists(installer), "安装验收仅接受访客的专用测试安装包");
        string directory = Path.Combine(Path.GetDirectoryName(installer), "Installed");
        Trace("GRID_INSTALLED_HOST_BEGIN");
        using (var setup = Start(installer, "/S /D=" + directory))
            Require(setup.WaitForExit(180000) && setup.ExitCode == 0, "测试安装器未完成");
        string executable = Path.Combine(directory, "souldesk.exe");
        renderer = Path.Combine(directory, "desktop-grid-winui", "SoulDeskGridWinUI.exe");
        Require(File.Exists(executable) && File.Exists(renderer) &&
            File.Exists(Path.Combine(directory, "desktop-grid-winui", "source", "LICENSE")) &&
            File.Exists(Path.Combine(directory, "desktop-grid-winui", "source", "deskbox-upstream.zip")) &&
            File.Exists(Path.Combine(directory, "desktop-grid-winui", "source", "deskbox.patch")), "安装包缺少程序或对应来源");
        Trace("GRID_INSTALLED_HOST_RESOURCES_READY");
        return executable;
    }

    private static string Digest(string path)
    {
        using (var hash = SHA256.Create())
        using (var stream = File.OpenRead(path))
            return BitConverter.ToString(hash.ComputeHash(stream)).Replace("-", "");
    }

    private static void PrepareDesktopFixtures(out string document, out string shortcut)
    {
        string desktop = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
        Require(desktop.StartsWith(@"C:\Users\ExplorerLab\", StringComparison.OrdinalIgnoreCase), "需要访客账户的桌面");
        document = Path.Combine(desktop, "SoulDeskTestGridA.txt");
        shortcut = Path.Combine(desktop, "SoulDeskTestGridB.lnk");
        File.WriteAllText(document, "SoulDesk isolated product test");
        dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
        dynamic link = shell.CreateShortcut(shortcut);
        link.TargetPath = System.Reflection.Assembly.GetExecutingAssembly().Location;
        link.Arguments = "--clicked";
        link.WindowStyle = 7;
        link.Save();
        Marshal.FinalReleaseComObject(link);
        Marshal.FinalReleaseComObject(shell);
        LocalJson.Write(Path.Combine(GuestRoot, "fixture.json"), new { document, shortcut });
    }

    private static void VerifyInstalledGridSearch(int productPid, string shortcut)
    {
        keybd_event(0x11, 0, 0, UIntPtr.Zero);
        keybd_event(0x12, 0, 0, UIntPtr.Zero);
        try { PressVirtualKey(0x46); }
        finally
        {
            keybd_event(0x12, 0, 2, UIntPtr.Zero);
            keybd_event(0x11, 0, 2, UIntPtr.Zero);
        }
        var search = WaitForWindow(productPid, "SoulDesk · 全局搜索", 10000);
        var surface = AutomationElement.FromHandle(search);
        var query = Named(surface, "搜索文件或快捷方式");
        object input = null;
        Require(query != null && query.TryGetCurrentPattern(ValuePattern.Pattern, out input), "全局搜索输入框不可用");
        ((ValuePattern)input).SetValue(Path.GetFileNameWithoutExtension(shortcut));
        var itemType = new PropertyCondition(AutomationElement.ControlTypeProperty, System.Windows.Automation.ControlType.ListItem);
        Wait(() => surface.FindAll(TreeScope.Descendants, itemType).Cast<AutomationElement>()
            .Any(item => item.Current.Name.Contains(Path.GetFileNameWithoutExtension(shortcut))),
            20000, "安装版全局搜索未找到原地分组的快捷方式");
        if (File.Exists(Clicked)) File.Delete(Clicked);
        query.SetFocus();
        PressVirtualKey(0x0D);
        Wait(() => File.Exists(Clicked), 10000, "全局搜索结果未启动原路径快捷方式");
        PostMessage(search, 0x10, IntPtr.Zero, IntPtr.Zero);
        Wait(() => !Native.IsWindowVisible(search), 6000, "全局搜索窗口没有关闭");
        Trace("GRID_INSTALLED_HOST_SEARCH_PASS");
    }

    private static void ClickGridSetting(IntPtr settings, string label)
    {
        var surface = AutomationElement.FromHandle(settings);
        var condition = new AndCondition(new PropertyCondition(AutomationElement.NameProperty, label),
            new PropertyCondition(AutomationElement.ControlTypeProperty, System.Windows.Automation.ControlType.Button),
            new PropertyCondition(AutomationElement.IsEnabledProperty, true));
        AutomationElement button = null;
        Wait(() => (button = surface.FindFirst(TreeScope.Descendants, condition)) != null, 20000,
            "主设置里没有可用按钮 " + label);
        InvokeOrClick(button);
    }

    private static void VerifyInstalledGridBackup(IntPtr settings, int engine, string root, string document, string shortcut)
    {
        ClickGridSetting(settings, "搜索与维护");
        var basePath = Path.Combine(GuestRoot, "installed-layout-" + Guid.NewGuid().ToString("N"));
        var export = basePath + ".json";
        TransferInstalledGridLayout(settings, engine, "导出布局", export);
        Wait(() => File.Exists(export), 10000, "安装版没有导出本地 JSON", () => Error(root));
        var layout = GridStore.ReadLayout(export);
        var tab = layout.Boxes.Single().Current();
        Require(tab.Items.Contains(document) && tab.Items.Contains(shortcut), "导出的布局缺少原路径引用");
        tab.Name = "安装包导入验收";
        var import = basePath + "-import.json";
        LocalJson.Write(import, layout);
        TransferInstalledGridLayout(settings, engine, "导入布局", import);
        Wait(() => new GridStore(root).State.Boxes.Single().Current().Name == tab.Name,
            10000, "安装版未从本地 JSON 导入布局");
        PostMessage(settings, 0x10, IntPtr.Zero, IntPtr.Zero);
        Trace("GRID_INSTALLED_HOST_BACKUP_PASS");
    }

    private static void TransferInstalledGridLayout(IntPtr settings, int engine, string action, string path)
    {
        ClickGridSetting(settings, action);
        IntPtr picker = IntPtr.Zero;
        Wait(() =>
        {
            Native.EnumWindows((window, _) =>
            {
                var type = new StringBuilder(40);
                uint pid;
                Native.GetWindowThreadProcessId(window, out pid);
                if (pid == engine && Native.IsWindowVisible(window) &&
                    GetClassName(window, type, type.Capacity) != 0 && type.ToString() == "#32770")
                    picker = window;
                return picker == IntPtr.Zero;
            }, IntPtr.Zero);
            return picker != IntPtr.Zero;
        }, 10000, "系统文件对话框未显示 " + action);
        Wait(() => GetForegroundWindow() == picker && Native.Responsive(WindowIdentity.Read(picker)),
            10000, "系统文件对话框未获得焦点");
        Trace("GRID_INSTALLED_FILE_PICKER " + Title(picker, true));
        // 隔离访客使用英文 Windows，Alt+N 聚焦系统对话框的文件名。
        SendKeys.SendWait("%n");
        SendKeys.SendWait("^a");
        SendKeys.SendWait(path);
        var field = AutomationElement.FocusedElement;
        object value = null;
        Require(GetForegroundWindow() == picker && field != null && field.TryGetCurrentPattern(ValuePattern.Pattern, out value) &&
            ((ValuePattern)value).Current.Value == path, "系统文件对话框未收到预期路径");
        PressVirtualKey(0x0D);
        Wait(() => !Native.IsWindowVisible(picker), 7000, "系统文件对话框未确认 " + action);
    }

    private static IntPtr WaitForWindow(int process, string title, int timeout)
    {
        IntPtr found = IntPtr.Zero;
        Wait(() =>
        {
            Native.EnumWindows((window, _) =>
            {
                uint pid;
                Native.GetWindowThreadProcessId(window, out pid);
                if (pid == process && Native.IsWindowVisible(window) && Title(window).StartsWith(title, StringComparison.Ordinal))
                    found = window;
                return found == IntPtr.Zero;
            }, IntPtr.Zero);
            return found != IntPtr.Zero;
        }, timeout, "未看到验收窗口 " + title);
        return found;
    }

    private static IntPtr WaitForGridManager(string root, out int owner)
    {
        string bin = Path.Combine(root, "desktop-grid", "bin") + "\\";
        int found = 0;
        IntPtr manager = IntPtr.Zero;
        Wait(() =>
        {
            Native.EnumWindows((window, _) =>
            {
                if (!Native.IsWindowVisible(window) ||
                    !Title(window).StartsWith("SoulDesk · 桌面格子", StringComparison.Ordinal))
                    return true;
                uint pid;
                Native.GetWindowThreadProcessId(window, out pid);
                try
                {
                    using (var process = Process.GetProcessById((int)pid))
                    {
                        if (process.ProcessName.Length != 64 ||
                            !process.MainModule.FileName.StartsWith(bin, StringComparison.OrdinalIgnoreCase))
                            return true;
                        found = process.Id;
                        manager = window;
                        return false;
                    }
                }
                catch (ArgumentException) { }
                catch (InvalidOperationException) { }
                catch (System.ComponentModel.Win32Exception) { }
                return true;
            }, IntPtr.Zero);
            return manager != IntPtr.Zero;
        }, 52000, "未发现对应格子进程的可见管理窗口",
            () => Error(Path.Combine(root, "desktop-grid")));
        owner = found;
        return manager;
    }

    private static AutomationElement Named(AutomationElement element, string name)
    {
        var exact = element.FindFirst(TreeScope.Descendants, new PropertyCondition(AutomationElement.NameProperty, name));
        if (exact != null || name != "设置")
            return exact;
        return element.FindAll(TreeScope.Descendants,
            new PropertyCondition(AutomationElement.ControlTypeProperty, System.Windows.Automation.ControlType.Button))
            .Cast<AutomationElement>().FirstOrDefault(item => item.Current.Name.Trim().EndsWith(name, StringComparison.Ordinal));
    }

    private static void ClickNamed(AutomationElement root, string text)
    {
        AutomationElement button = null;
        Wait(() => (button = Named(root, text)) != null, 20000, "未看到控件 " + text);
        InvokeOrClick(button);
    }

    private static void ClickAt(AutomationElement element, bool rightButton)
    {
        var bounds = element.Current.BoundingRectangle;
        Require(!bounds.IsEmpty, "控件不可点击");
        SetCursorPos((int)(bounds.Left + bounds.Width / 2), (int)(bounds.Top + bounds.Height / 2));
        mouse_event(rightButton ? 8u : 2u, 0, 0, 0, UIntPtr.Zero);
        mouse_event(rightButton ? 16u : 4u, 0, 0, 0, UIntPtr.Zero);
    }

    private static void ClickTrayItem(string name = "桌面格子")
    {
        var handle = Native.FindWindowEx(IntPtr.Zero, IntPtr.Zero, "Shell_TrayWnd", null);
        Require(handle != IntPtr.Zero, "找不到访客任务栏");
        var taskbar = AutomationElement.FromHandle(handle);
        var icon = Named(taskbar, "SoulDesk");
        if (icon == null || icon.Current.IsOffscreen)
        {
            var overflow = Named(taskbar, "Show hidden icons") ?? Named(taskbar, "显示隐藏的图标");
            if (overflow != null)
                ClickAt(overflow, false);
            else
            {
                // Windows 的 Win+B 会把焦点移到通知区域。
                keybd_event(0x5B, 0, 0, UIntPtr.Zero);
                PressVirtualKey(0x42);
                keybd_event(0x5B, 0, 2, UIntPtr.Zero);
                Thread.Sleep(750);
                PressVirtualKey(0x20);
            }
            var iconButton = new AndCondition(new PropertyCondition(AutomationElement.NameProperty, "SoulDesk"),
                new PropertyCondition(AutomationElement.ControlTypeProperty, System.Windows.Automation.ControlType.Button));
            Wait(() => (icon = FindTrayControl(iconButton)) != null && !icon.Current.IsOffscreen,
                12000, "找不到 SoulDesk 托盘图标");
        }
        ClickAt(icon, true);
        var menuItem = new AndCondition(new PropertyCondition(AutomationElement.NameProperty, name),
            new PropertyCondition(AutomationElement.ControlTypeProperty, System.Windows.Automation.ControlType.MenuItem));
        AutomationElement entry = null;
        Wait(() => (entry = FindTrayControl(menuItem)) != null,
            15000, "未看到托盘菜单项 " + name);
        object invoke;
        if (entry.TryGetCurrentPattern(InvokePattern.Pattern, out invoke))
            ((InvokePattern)invoke).Invoke();
        else ClickAt(entry, false);
    }

    private static AutomationElement FindTrayControl(Condition condition)
    {
        try { return AutomationElement.RootElement.FindFirst(TreeScope.Descendants, condition); }
        catch (ElementNotAvailableException) { return null; }
        catch (COMException error)
        {
            if (error.ErrorCode != unchecked((int)0x8000FFFF)) throw;
            return null;
        }
    }

    private static void PressVirtualKey(byte key)
    {
        keybd_event(key, 0, 0, UIntPtr.Zero);
        keybd_event(key, 0, 2, UIntPtr.Zero);
    }

    private static object Scenario(string scenario, string executable, string document, string shortcut, string fingerprint,
        string renderer, bool externalPointer, string displayDriver, out bool casePassed)
    {
        string root = Path.Combine(GuestRoot, scenario + "-" + Guid.NewGuid().ToString("N"));
        var store = new GridStore(root);
        bool gestures = renderer != null && scenario == "normal-exit";
        bool shortcutEdge = scenario == "renderer-shortcut-edge";
        bool tabs = scenario == "renderer-tabs";
        bool compactPlacement = scenario == "renderer-compact-placement";
        bool placement = scenario == "renderer-placement" || compactPlacement;
        bool grouping = scenario == "renderer-group";
        bool advanced = scenario == "renderer-advanced";
        string moveFixture = advanced ? Path.Combine(Path.GetDirectoryName(document),
            "SoulDeskMove-" + Guid.NewGuid().ToString("N") + ".txt") : null;
        bool mixedDisplay = scenario == "renderer-display-mixed";
        store.Change(state =>
        {
            var box = state.Add("产品接管测试", null);
            box.Collapsed = gestures || compactPlacement || shortcutEdge;
            if ((placement && !compactPlacement) || grouping)
                box.SetCollapseMode(GridBox.Expanded);
            else if (placement || displayDriver != null)
                box.HoverExpand = compactPlacement;
            if (!gestures)
                state.Attach(box.Current().Id, new[] { document });
            if (tabs)
            {
                box.HoverExpand = false;
                box.Tabs.Add(new GridTab { Name = "标签归档" });
            }
            if (grouping)
            {
                var target = state.Add("验收目标格子", null);
                target.SetCollapseMode(GridBox.Expanded);
                state.Place("qa-initial", target.Id, new GridPosition
                {
                    Monitor = Native.MonitorId(Screen.PrimaryScreen), X = .32, Y = .67
                });
            }
            if (advanced)
            {
                box.SetCollapseMode(GridBox.Expanded);
                box.BoundMonitor = "@primary";
                box.Current().Artwork["TitleIconImage"] = "title-icon.png";
                box.Current().Artwork["BackgroundImage"] = "background.png";
                box.Current().Rules = Path.GetFileName(moveFixture);
                string extra = Path.Combine(root, "extra.txt");
                File.WriteAllText(extra, "second stack member");
                state.Attach(box.Current().Id, new[] { document, extra });
                var stackName = "Manual:" + Guid.NewGuid().ToString("N");
                var json = new JavaScriptSerializer();
                box.Current().StackSettings["FileStackMemberOverrides"] = json.Serialize(
                    new Dictionary<string, string[]> { { stackName, new[] { document, extra } } });
                box.Current().StackSettings["FileStackNameOverrides"] = json.Serialize(
                    new Dictionary<string, string> { { stackName, "验收自定义堆栈" } });
                string asset = Path.Combine(root, "artwork", "widget-assets", box.Current().Id);
                Directory.CreateDirectory(asset);
                using (var bitmap = new Bitmap(24, 24))
                using (var graphics = Graphics.FromImage(bitmap))
                {
                    graphics.Clear(Color.DeepSkyBlue);
                    bitmap.Save(Path.Combine(asset, "title-icon.png"), System.Drawing.Imaging.ImageFormat.Png);
                    bitmap.Save(Path.Combine(asset, "background.png"), System.Drawing.Imaging.ImageFormat.Png);
                }
                var target = state.Add("联动验收格子", null);
                target.SetCollapseMode(GridBox.Expanded);
                target.BoundMonitor = "@primary";
                string displayProbe = Path.Combine(root, "display-preference-proof.log");
                File.WriteAllText(displayProbe, "扩展名显示验收");
                state.Attach(target.Current().Id, new[] { displayProbe });
                state.CapsuleBar = "Horizontal";
                state.Place("qa-initial", target.Id, new GridPosition {
                    Monitor = Native.MonitorId(Screen.PrimaryScreen), X = .28, Y = .65
                });
            }
        });
        var shell = ShellDesktop.Find();
        var baseline = ReadIcons(document, shortcut);
        Require(baseline != null, "接管前未捕获测试图标");
        var iconErrors = new List<string>();

        string renderArgument = renderer == null ? "" : " --renderer-exe \"" + renderer + "\"";
        using (var host = Process.Start(new ProcessStartInfo("cmd.exe", "/d /c ping -n 360 127.0.0.1 >nul")
            { UseShellExecute = false, CreateNoWindow = true }))
        using (var product = Start(executable, "--open \"" + root + "\" --parent " + host.Id + " 0" + renderArgument))
        {
            var recovery = new Recovery(root);
            try
            {
                IntPtr managerHandle = IntPtr.Zero;
                Wait(() => (managerHandle = FindProductWindow(product.Id)) != IntPtr.Zero,
                    55000, "产品设置窗口没有出现", () => Error(root));
                var startup = Stopwatch.StartNew();
                EnableGrid(managerHandle);
                GridLease lease = null;
                Wait(() => (lease = recovery.Current()) != null && recovery.Signaled("ready", lease.Token) &&
                    FileViewReady(root, lease), 85000,
                    "未能确认 Windows 桌面文件视图", () => ManagerContents(managerHandle) + " " + Error(root));
                if (!advanced) PostMessage(managerHandle, 0x10, IntPtr.Zero, IntPtr.Zero);
                IntPtr rendererWindow = renderer == null ? IntPtr.Zero :
                    VerifyActiveRenderer(root, renderer, lease, grouping || advanced ? "产品接管测试" : null,
                        grouping || advanced ? 2 : 1);
                long startupMs = startup.ElapsedMilliseconds;

                Point position = CenterIcon(baseline[1].NativeBounds);
                Wait(() => ShellIcon(product.Id, shortcut, position) != null, 7000, "未分组图标原坐标没有命中 Windows 文件视图");
                DoubleClickAndCheck(position, "首次接管");
                Require(Fingerprint(document, shortcut) == fingerprint, "接管时路径、内容或属性发生变化");
                Trace("GRID_ACTIVE " + scenario);
                if (gestures)
                {
                    VerifyRendererGestures(root, product.Id, lease.Renderer.Pid, rendererWindow,
                        document, CenterIcon(baseline[0].NativeBounds), shortcut, position);
                    Require(Fingerprint(document, shortcut) == fingerprint, "拖放改变了原始文件或快捷方式");
                }
                if (shortcutEdge)
                {
                    WindowRect capsule;
                    Require(GetWindowRect(rendererWindow, out capsule) && capsule.Bottom - capsule.Top < 85,
                        "快捷方式拖放前格子没有收起");
                    var header = new Point((capsule.Left + capsule.Right) / 2, (capsule.Top + capsule.Bottom) / 2);
                    Require(HitPid(header) == lease.Renderer.Pid, "鼠标无法命中当前格子的胶囊");
                    DragToRenderer(root, product.Id, rendererWindow, position, shortcut, header, capsule.Bottom - capsule.Top, true);
                    Trace("GRID_SHORTCUT_EDGE_PASS");
                }
                if (tabs)
                    VerifyRendererTabs(root, lease, rendererWindow, renderer);
                if (placement)
                {
                    var looseIcon = WindowFromPoint(position);
                    VerifyRendererPlacement(root, lease, rendererWindow, renderer, externalPointer, compactPlacement);
                    Require(WindowFromPoint(position) == looseIcon, "拖动格子后重建了未分组图标");
                    if (!compactPlacement)
                        Require(new GridStore(root).State.Boxes.Single().DisplayMode == GridBox.Expanded,
                            "拖动覆盖了始终展开模式");
                }
                if (grouping)
                    VerifyRendererGrouping(root, lease, rendererWindow, renderer, document);
                if (advanced)
                    lease = VerifyAdvancedExplorer(root, product.Id, lease, rendererWindow, renderer, managerHandle, moveFixture);
                if (displayDriver != null)
                    lease = VerifyRendererDisplayLayout(root, lease, rendererWindow, renderer, displayDriver, mixedDisplay,
                        stage =>
                        {
                            Require(Fingerprint(document, shortcut) == fingerprint, stage + "的样本路径、内容或属性发生变化");
                            try { VerifyShellShortcut(product.Id, shortcut, position, stage, baseline[1].NativeBounds); }
                            catch (TimeoutException error)
                            {
                                iconErrors.Add(error.Message);
                                Trace("GRID_DISPLAY_ICON_FAIL " + error.Message);
                            }
                            catch (InvalidOperationException error)
                            {
                                iconErrors.Add(error.Message);
                                Trace("GRID_DISPLAY_ICON_FAIL " + error.Message);
                            }
                        });

                var watch = Stopwatch.StartNew();
                bool gracefulExit = scenario == "normal-exit" || tabs || placement || grouping || advanced || shortcutEdge || displayDriver != null;
                if (gracefulExit) host.Kill();
                if (scenario == "forced-end") product.Kill();
                if (scenario == "renderer-end")
                    using (var process = lease.Renderer.OpenProcess())
                    {
                        Require(process != null && References.Equal(process.MainModule.FileName, renderer),
                            "界面故障目标不属于隔离测试包");
                        process.Kill();
                    }
                if (scenario == "ui-hang" || scenario == "renderer-hang")
                {
                    uint pid;
                    bool freezeRenderer = scenario == "renderer-hang";
                    uint thread = Native.GetWindowThreadProcessId(freezeRenderer ? rendererWindow : lease.Owner.Hwnd, out pid);
                    Require(pid == (freezeRenderer ? lease.Renderer.Pid : product.Id), "控制窗口不属于测试程序");
                    var handle = OpenThread(2, false, thread);
                    Require(handle != IntPtr.Zero, "无法冻结测试界面线程");
                    try { Require(SuspendThread(handle) != uint.MaxValue, "未能模拟界面卡死"); }
                    finally { CloseHandle(handle); }
                }
                int explorerPid = lease.Desktop.Pid;
                if (scenario == "explorer-restart")
                {
                    lease = RestartTestExplorer(root, lease, renderer);
                    explorerPid = lease.Desktop.Pid;
                    VerifyShellShortcut(product.Id, shortcut, position, "Explorer 重连后");
                    host.Kill();
                }
                List<DesktopItem> restored = null;
                Wait(() => (restored = ReadIcons(document, shortcut)) != null, 22000,
                    "Explorer 图标未恢复可见", () => Error(root));
                long recoveryMs = watch.ElapsedMilliseconds;
                // Explorer 选中长文件名时会展开文字区域，因此验证图标锚点和原坐标上的实际双击。
                Require(CenterIcon(restored[1].NativeBounds) == position, "未分组快捷方式坐标变化 · " +
                    baseline[1].NativeBounds + " → " + restored[1].NativeBounds);
                Require(CenterIcon(restored[0].NativeBounds) == CenterIcon(baseline[0].NativeBounds),
                    "分组文件恢复时原坐标变化 · " + baseline[0].NativeBounds + " → " + restored[0].NativeBounds);
                Wait(() => recovery.Signaled("done", lease.Token), 6500, "恢复进程没有交还图标");
                if (renderer != null)
                    Wait(() =>
                    {
                        using (var process = lease.Renderer.OpenProcess()) return process == null;
                    }, 6500, "Explorer 已恢复，但 WinUI 格子进程仍在运行");
                if ((gracefulExit || scenario == "explorer-restart") &&
                    (!product.WaitForExit(6500) || product.ExitCode != 0))
                    throw new InvalidOperationException("格子引擎未正常退出 · " + Error(root));
                Wait(() => HitPid(position) == explorerPid && Native.Responsive(lease.Desktop),
                    6000, "恢复后原坐标没有命中可响应的 Explorer");
                DoubleClickAndCheck(position, "还原原生桌面后");
                Require(Fingerprint(document, shortcut) == fingerprint, "恢复后路径、SHA256 或属性变化");
                casePassed = iconErrors.Count == 0;
                return new { scenario, passed = casePassed, startupMs, recoveryMs, originalExplorerPid = shell.View.Pid,
                    resultingExplorerPid = explorerPid, clickedWhileManaged = true, clickedAfterRecovery = true,
                    rendererVisibleWhileManaged = renderer != null,
                    mouseCollapseAndFileAndShortcutDrop = gestures,
                    shortcutDropOnWidgetEdge = shortcutEdge,
                    activeTabAndManualCollapseSaved = tabs,
                    mousePlacementSaved = placement,
                    mergedAndDetachedWithoutMovingFiles = grouping,
                    winUiDualDisplayRestored = displayDriver != null,
                    mixedDpiExplorerRestarted = mixedDisplay,
                    unchangedUngroupedCoordinates = casePassed,
                    unchangedGroupedCoordinatesAfterRecovery = true, iconErrors,
                    pathsAttributesAndSha256Preserved = true };
            }
            finally
            {
                try
                {
                    if (!host.HasExited) host.Kill();
                    using (var restore = Start(executable, "--restore \"" + root + "\"")) restore.WaitForExit(5000);
                    if (!product.WaitForExit(6500)) product.Kill();
                }
                catch (InvalidOperationException) { }
            }
        }
    }

    private static GridLease RestartTestExplorer(string root, GridLease previous, string renderer)
    {
        VerifyGuestIdentity();
        string path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe");
        using (var explorer = previous.Desktop.OpenProcess())
        {
            Require(explorer != null && References.Equal(explorer.MainModule.FileName, path), "Explorer 身份不匹配");
            explorer.Kill();
            Require(explorer.WaitForExit(10000), "旧 Explorer 未退出");
        }
        var recovery = new Recovery(root);
        var watch = Stopwatch.StartNew();
        GridLease current = null;
        bool launchRequested = false;
        Wait(() =>
        {
            var shell = ShellDesktop.Find();
            if (shell == null)
            {
                if (!launchRequested && watch.ElapsedMilliseconds > 10000 && Native.GetShellWindow() == IntPtr.Zero)
                {
                    launchRequested = true;
                    using (Start(path, "")) { }
                }
                return false;
            }
            current = recovery.Current();
            return current != null && current.Token != previous.Token && current.Desktop.Pid != previous.Desktop.Pid &&
                shell.View.Pid == current.Desktop.Pid && recovery.Signaled("ready", current.Token) && FileViewReady(root, current);
        }, 130000, "Explorer 重启后格子未重新连接", () => Error(root));
        if (renderer != null)
        {
            Require(current.RendererSession != previous.RendererSession, "Explorer 重启后沿用了旧界面会话");
            VerifyActiveRenderer(root, renderer, current);
        }
        Trace("GRID_REJOINED explorer-restart " + current.Desktop.Pid);
        return current;
    }

    private static bool FileViewReady(string root, GridLease lease)
    {
        if (lease == null || !lease.SystemView || !ShellDesktop.Matches(lease.Desktop)) return false;
        var layout = GridStore.ReadLayout(Path.Combine(root, "layout.json"));
        bool needsFilter = DesktopFolderView.Exclusions(layout.Tabs(), ShellDesktop.Folders(), ShellDesktop.Files()).Count != 0;
        return DesktopFolderView.Active(lease) == needsFilter &&
            Native.IsWindowVisible(lease.Desktop.Hwnd) == !needsFilter;
    }

    // 格外应命中 Explorer 或引擎承载的系统列表。自绘窗即使在同一坐标和进程也不能通过。
    private static AutomationElement ShellIcon(int engine, string path, Point point)
    {
        var desktop = ShellDesktop.Find();
        if (desktop == null) return null;
        IntPtr window = WindowFromPoint(point);
        if (window != desktop.View.Hwnd && (HitPid(point) != engine || Native.IsWindowVisible(desktop.View.Hwnd)))
            return null;
        var type = new StringBuilder(128);
        GetClassName(window, type, type.Capacity);
        if (type.ToString() != "SysListView32") return null;
        try
        {
            var element = AutomationElement.FromPoint(new System.Windows.Point(point.X, point.Y));
            if (element == null || element.Current.ControlType != ControlType.ListItem) return null;
            string shown = element.Current.Name;
            return shown == Path.GetFileName(path) || shown == Path.GetFileNameWithoutExtension(path) ? element : null;
        }
        catch (ElementNotAvailableException) { return null; }
    }

    private static void VerifyShellShortcut(int productPid, string shortcut, Point position, string stage,
        Rectangle? originalBounds = null)
    {
        AutomationElement icon = null;
        Wait(() => (icon = ShellIcon(productPid, shortcut, position)) != null, 7000,
            stage + "未分组快捷方式没有命中 Windows 列表");
        if (originalBounds.HasValue)
        {
            var rect = icon.Current.BoundingRectangle;
            var actual = new Rectangle((int)rect.X, (int)rect.Y, (int)rect.Width, (int)rect.Height);
            Require(actual.Contains(position) && CenterIcon(actual) == CenterIcon(originalBounds.Value),
                stage + "快捷方式偏离了系统位置");
        }
        DoubleClickAndCheck(position, stage);
        Trace("GRID_DISPLAY_ICON_PASS " + stage + " " + position);
    }

    private static void EnableGrid(IntPtr manager)
    {
        IntPtr button = IntPtr.Zero;
        EnumChildWindows(manager, (window, _) =>
        {
            if (Title(window, true) == "启用格子") button = window;
            return button == IntPtr.Zero;
        }, IntPtr.Zero);
        Require(button != IntPtr.Zero, "启用按钮没有出现 · " + ManagerContents(manager));
        var control = AutomationElement.FromHandle(button);
        object invoke;
        if (control.TryGetCurrentPattern(InvokePattern.Pattern, out invoke))
            ((InvokePattern)invoke).Invoke();
        else
            PostMessage(GetParent(button), 0x111, new IntPtr(GetDlgCtrlID(button)), button);
    }

    private static IntPtr VerifyActiveRenderer(string root, string renderer, GridLease lease,
        string title = null, int count = 1)
    {
        Require(lease.Renderer != null && References.Equal(lease.RendererImage, renderer),
            "接管租约未保护指定的 WinUI 界面");
        IntPtr window = IntPtr.Zero;
        Wait(() =>
        {
            string directory = Path.Combine(root, "deskbox-renderer-" + lease.RendererSession);
            var pulse = LocalJson.TryRead<GridRendererPulse>(Path.Combine(directory, "pulse.json"));
            var published = LocalJson.TryRead<GridRenderState>(Path.Combine(directory, "state.json"));
            if (pulse == null || pulse.Session != lease.RendererSession || pulse.Pid != lease.Renderer.Pid ||
                pulse.Windows == null || pulse.Windows.Length != count || published == null ||
                published.Session != lease.RendererSession || !published.Visible || published.Closing ||
                pulse.Revision != published.Revision)
                return false;
            var current = pulse.Windows.Select(handle => new IntPtr(handle))
                .FirstOrDefault(handle => title == null || Title(handle).StartsWith(title, StringComparison.Ordinal));
            var identity = WindowIdentity.Read(current);
            var shell = ShellDesktop.Find();
            int cloaked;
            WindowRect bounds;
            if (shell == null || identity == null || identity.Pid != lease.Renderer.Pid ||
                Native.GetWindow(current, 4) != shell.Host.Hwnd || !Native.IsWindowVisible(current) ||
                DwmGetWindowAttribute(current, 14, out cloaked, sizeof(int)) != 0 || cloaked != 0 ||
                !GetWindowRect(current, out bounds) || bounds.Right - bounds.Left < 50 || bounds.Bottom - bounds.Top < 20)
                return false;
            window = current;
            return true;
        }, 10000, "WinUI 格子没有在当前 Explorer 桌面显示", () => Error(root));
        Trace("GRID_RENDERER_ACTIVE " + lease.Renderer.Pid + " " + lease.RendererSession);
        return window;
    }

    private static void VerifyRendererGestures(string root, int productPid, int rendererPid, IntPtr window,
        string document, Point documentPosition, string shortcut, Point shortcutPosition)
    {
        WindowRect capsule;
        Require(GetWindowRect(window, out capsule), "无法读取格子标题条坐标");
        int height = capsule.Bottom - capsule.Top;
        var header = new Point(capsule.Left + (capsule.Right - capsule.Left) / 2, capsule.Top + height / 2);
        Require(HitPid(header) == rendererPid, "桌面鼠标无法命中格子标题条");
        SetCursorPos(header.X, header.Y);
        Wait(() =>
        {
            WindowRect bounds;
            return GetWindowRect(window, out bounds) && bounds.Bottom - bounds.Top > height + 36;
        }, 8500, "鼠标悬停后未展开格子");
        SetCursorPos(shortcutPosition.X, shortcutPosition.Y);
        Wait(() =>
        {
            WindowRect bounds;
            return GetWindowRect(window, out bounds) && bounds.Bottom - bounds.Top <= height + 5;
        }, 8500, "鼠标移开后未折叠格子");
        DragToRenderer(root, productPid, window, documentPosition, document, header, height);
        DragToRenderer(root, productPid, window, shortcutPosition, shortcut, header, height, true);
        Trace("GRID_RENDERER_GESTURES_PASS");
    }

    private static GridLease VerifyAdvancedExplorer(string root, int engine, GridLease lease, IntPtr first, string renderer,
        IntPtr manager, string moveFixture)
    {
        var second = VerifyActiveRenderer(root, renderer, lease, "联动验收格子", 2);
        var original = new GridStore(root).State;
        Require(original.Boxes.All(box => box.BoundMonitor == "@primary"), "主屏绑定未恢复");
        string session = Path.Combine(root, "deskbox-renderer-" + lease.RendererSession);
        var ready = new JavaScriptSerializer().DeserializeObject(File.ReadAllText(Path.Combine(session, "preview-ready.json")))
            as Dictionary<string, object>;
        var windows = (System.Collections.IEnumerable)ready["windows"];
        var details = windows.Cast<Dictionary<string, object>>().Single(item => (string)item["name"] == "产品接管测试");
        Trace("GRID_ADVANCED_CONTENT " + new JavaScriptSerializer().Serialize(details));
        Require((bool)details["titleImage"] && (bool)details["backgroundImage"] &&
            ((System.Collections.IEnumerable)details["stacks"]).Cast<string>().Contains("验收自定义堆栈"),
            "真实格子未读取标题图标、背景图或自定义堆栈");
        WindowRect a, b = new WindowRect();
        Require(GetWindowRect(first, out a) && GetWindowRect(second, out b), "联动前窗口无效");
        var primary = Screen.PrimaryScreen.WorkingArea;
        Require(primary.Contains(a.Left, a.Top) && primary.Contains(b.Left, b.Top), "绑定的格子没有定位至主屏");
        var title = AutomationElement.FromHandle(first).FindFirst(TreeScope.Descendants,
            new PropertyCondition(AutomationElement.AutomationIdProperty, "TitleText"));
        Require(title != null, "未找到联动拖动的标题");
        var bounds = title.Current.BoundingRectangle;
        var start = new Point((int)(bounds.Left + bounds.Width / 2), (int)(bounds.Top + bounds.Height / 2));
        keybd_event(0x11, 0, 0, UIntPtr.Zero);
        try { DragWindowTitle(first, a, start, new Point(start.X - 86, start.Y + 40)); }
        finally { keybd_event(0x11, 0, 2, UIntPtr.Zero); }
        Wait(() =>
        {
            var moved = new GridStore(root).State;
            WindowRect left, right;
            return moved.Layouts.Any(profile => profile.Key != "qa-initial" &&
                profile.Value.Keys.Intersect(original.Boxes.Select(box => box.Id)).Count() == 2) &&
                GetWindowRect(first, out left) && GetWindowRect(second, out right) &&
                Math.Abs(left.Left - a.Left) >= 30 && Math.Abs((left.Left - a.Left) - (right.Left - b.Left)) < 5;
        }, 15000, "真实鼠标 Ctrl 拖动未同时保存两个格子");
        Trace("GRID_ADVANCED_MOVE_PASS");
        foreach (var box in original.Boxes)
            SendAdvancedRequest(session, new GridRenderRequest { Action = "collapse-mode", Box = box.Id, CollapseMode = GridBox.Click });
        Wait(() =>
        {
            WindowRect left, right;
            return GetWindowRect(first, out left) && GetWindowRect(second, out right) &&
                left.Bottom - left.Top < 85 && right.Bottom - right.Top < 85 && Math.Abs(left.Top - right.Top) <= 2 &&
                (left.Right <= right.Left || right.Right <= left.Left);
        }, 10000, "真实 Explorer 中的两个胶囊未横向排列");
        Trace("GRID_ADVANCED_CAPSULE_PASS");

        SetForegroundWindow(manager);
        var management = AutomationElement.FromHandle(manager);
        ClickNamed(management, "设置");
        int settingsOwner = 0;
        IntPtr settingsWindow = IntPtr.Zero;
        Wait(() => (settingsWindow = FindPreviewForm("SoulDesk · 设置", out settingsOwner)) != IntPtr.Zero,
            20000, "未打开独立 WinUI 设置窗口");
        string settingsSession = Directory.GetDirectories(root, "deskbox-renderer-*").Single(directory =>
        {
            var state = LocalJson.TryRead<GridRenderState>(Path.Combine(directory, "state.json"));
            return state != null && state.SettingsOnly && !state.Closing;
        });
        SendAdvancedRequest(settingsSession, new GridRenderRequest
            { Action = "settings-edit", Setting = "WidgetCapsuleBarPlacement", Value = "Bottom" });
        Wait(() =>
        {
            WindowRect left, right;
            return GetWindowRect(first, out left) && GetWindowRect(second, out right) &&
                Math.Abs(left.Bottom - primary.Bottom) <= 3 && Math.Abs(right.Bottom - primary.Bottom) <= 3;
        }, 10000, "真实桌面的两个胶囊未应用贴底设置");
        Require(new GridStore(root).State.Preferences["WidgetCapsuleBarPlacement"] == "Bottom",
            "胶囊贴底设置未写入布局");
        SendAdvancedRequest(settingsSession, new GridRenderRequest
            { Action = "settings-edit", Setting = "WidgetCapsuleBarPlacement", Value = "Floating" });
        SendAdvancedRequest(session, new GridRenderRequest
            { Action = "collapse-mode", Box = original.Boxes[1].Id, CollapseMode = GridBox.Expanded });
        SendAdvancedRequest(settingsSession, new GridRenderRequest
            { Action = "settings-edit", Setting = "ShowFileExtensions", Value = "true" });
        Wait(() => Named(AutomationElement.FromHandle(second), "display-preference-proof.log") != null,
            12000, "真实格子没有应用文件扩展名显示设置");
        Trace("GRID_ADVANCED_PREFERENCES_PASS");
        Require(PostMessage(settingsWindow, 0x10, IntPtr.Zero, IntPtr.Zero), "未能关闭 WinUI 设置窗口");
        Wait(() => !Native.IsWindowVisible(settingsWindow), 8000, "WinUI 设置窗口关闭后仍然可见");
        SetForegroundWindow(manager);
        Trace("GRID_ADVANCED_SETTINGS_PASS");
        ClickNamed(AutomationElement.FromHandle(manager), "桌面整理");
        AutomationElement previewButton = null;
        Wait(() => (previewButton = Named(AutomationElement.FromHandle(manager), "预览整理")) != null &&
            !previewButton.Current.IsOffscreen, 12000, "整理页面没有显示归类按钮", () => ManagerContents(manager));
        File.WriteAllText(moveFixture, "SoulDesk isolated original file");
        var before = Fingerprint(moveFixture);
        InvokeOrClick(previewButton);
        AutomationElement apply = null;
        Wait(() => (apply = Named(AutomationElement.RootElement, "应用分组")) != null,
            20000, "没有打开归类预览", () => ManagerContents(manager) + " " + Error(root));
        InvokeOrClick(apply);
        Wait(() => new GridStore(root).State.Tabs().Any(tab => tab.Items.Contains(moveFixture)),
            20000, "桌面归类未保存引用");
        Require(File.Exists(moveFixture) && Fingerprint(moveFixture) == before &&
            !new GridOrganization(root).Read().Any(item => item.Source == moveFixture),
            "归类改变了原文件或产生搬移记录");
        string snapshot = Path.Combine(session, "state.json");
        Wait(() => LocalJson.Read<GridRenderState>(snapshot).Boxes.SelectMany(placement => placement.Box.Tabs)
                .Any(t => t.Items.Contains(moveFixture)) && Native.IsWindowVisible(first),
            12000, "新增文件未在原窗口同步");
        ClickNamed(AutomationElement.FromHandle(manager), "查看历史");
        Trace("GRID_ADVANCED_ORGANIZATION_PASS");
        var recovery = new Recovery(root);
        GridLease latest = null;
        Wait(() => (latest = recovery.Current()) != null && recovery.Signaled("ready", latest.Token) &&
            !recovery.Signaled("done", latest.Token) && FileViewReady(root, latest), 75000,
            "整理后 Explorer 接管未恢复");
        Require(latest.Owner.Pid == engine && latest.Token == lease.Token && Native.IsWindowVisible(first),
            "普通文件刷新不应重启格子或交还图标");
        int historyOwner;
        FindPreviewForm("整理历史", out historyOwner);
        Require(historyOwner == engine, "停止宿主前整理历史对话框没有保持打开");
        return latest;
    }

    private static void SendAdvancedRequest(string session, GridRenderRequest request)
    {
        string statePath = Path.Combine(session, "state.json");
        // 用于自动验收的请求绕过了界面的互斥提交。若恰逢桌面刷新，只对版本冲突重取一次快照。
        for (int attempt = 0; attempt < 2; attempt++)
        {
            var state = LocalJson.Read<GridRenderState>(statePath);
            request.Version = state.Version;
            request.Session = state.Session;
            request.Revision = state.Revision;
            request.Id = Guid.NewGuid().ToString("N");
            LocalJson.Write(Path.Combine(session, "request.json"), request);
            GridRenderState reply = null;
            Wait(() =>
            {
                reply = LocalJson.TryRead<GridRenderState>(statePath);
                return reply != null && reply.Completed == request.Id;
            }, 7000, "格子引擎未确认验收请求 " + (request.Setting ?? request.Action));
            if (reply.Error == null) return;
            if (attempt == 0 && reply.Error == "格子已更新，请重新操作。") continue;
            throw new InvalidOperationException("格子引擎拒绝验收请求 " +
                (request.Setting ?? request.Action) + " · " + reply.Error);
        }
    }

    private static void VerifyRendererTabs(string root, GridLease lease, IntPtr window, string renderer)
    {
        string path = Path.Combine(root, "layout.json");
        var original = GridStore.ReadLayout(path).Boxes.Single();
        string target = original.Tabs.Single(tab => tab.Name == "标签归档").Id;
        var surface = AutomationElement.FromHandle(window);
        ClickNamed(surface, "标签归档");
        Wait(() => GridStore.ReadLayout(path).Boxes.Single().Active == target &&
            Title(window).StartsWith("标签归档", StringComparison.Ordinal), 10000, "切换的标签没有应用到原窗口或写入布局");
        Require(VerifyActiveRenderer(root, renderer, lease, "标签归档") == window, "切换标签时更换了格子窗口");

        WindowRect expanded;
        Require(GetWindowRect(window, out expanded), "无法验证折叠前的格子坐标");
        SetCursorPos(expanded.Left + 30, expanded.Top + 22);
        var fold = new OrCondition(
            new PropertyCondition(AutomationElement.AutomationIdProperty, "CollapseButton"),
            new PropertyCondition(AutomationElement.NameProperty, "收起"),
            new PropertyCondition(AutomationElement.NameProperty, "折叠"));
        AutomationElement button = null;
        Wait(() => (button = surface.FindFirst(TreeScope.Descendants, fold)) != null, 10000, "找不到格子的折叠按钮");
        object invoke;
        if (button.TryGetCurrentPattern(InvokePattern.Pattern, out invoke))
            ((InvokePattern)invoke).Invoke();
        else
            ClickAt(button, false);
        Wait(() =>
        {
            WindowRect compact;
            return GetWindowRect(window, out compact) && compact.Bottom - compact.Top < expanded.Bottom - expanded.Top - 36 &&
                GridStore.ReadLayout(path).Boxes.Single().Collapsed;
        }, 10000, "手动折叠没有应用到窗口或写入布局");
        Require(new GridStore(root).State.Boxes.Single().Active == target, "折叠时丢失当前标签");
        Trace("GRID_RENDERER_TABS_PASS");
    }

    private static void VerifyRendererGrouping(string root, GridLease lease, IntPtr sourceWindow, string renderer, string document)
    {
        var store = new GridStore(root);
        var source = store.State.Boxes.Single(box => box.Current().Name == "产品接管测试");
        var target = store.State.Boxes.Single(box => box.Current().Name == "验收目标格子");
        string sourceTab = source.Active;
        var targetWindow = VerifyActiveRenderer(root, renderer, lease, "验收目标格子", 2);

        OpenRendererGroupMenu(sourceWindow, lease.Renderer.Pid);
        var join = FindRendererMenuItem(lease.Renderer.Pid, "组合格子…", "Combine with another widget…");
        ClickAt(join, false);
        var targetMenuItem = FindRendererMenuItem(lease.Renderer.Pid, "验收目标格子");
        InvokeOrClick(targetMenuItem);
        Wait(() =>
        {
            var merged = new GridStore(root).State.Boxes;
            return merged.Count == 1 && merged[0].Id == target.Id && merged[0].Active == target.Active &&
                merged[0].Tabs.Select(tab => tab.Id).SequenceEqual(new[] { target.Active, sourceTab }) &&
                merged[0].Tabs[1].Items.Contains(document);
        }, 10000, "格子菜单合组后没有保存正确的标签和文件引用",
            () => GridRendererRequestSummary(root, lease.RendererSession));
        Require(VerifyActiveRenderer(root, renderer, lease) == targetWindow, "合组后没有保留目标格子窗口");
        Trace("GRID_RENDERER_GROUP_MERGE_PASS");

        ClickNamed(AutomationElement.FromHandle(targetWindow), "产品接管测试");
        Wait(() => new GridStore(root).State.Boxes.Single().Active == sourceTab &&
            Title(targetWindow).StartsWith("产品接管测试", StringComparison.Ordinal),
            10000, "合组后的文件标签没有切换到界面");
        Require(VerifyActiveRenderer(root, renderer, lease, "产品接管测试") == targetWindow,
            "合组后切换活动标签时更换了窗口");
        // 合组后标签条取代单格标题，在标签条右侧的标题栏空白处打开窗口菜单。
        WindowRect groupedBounds;
        Require(GetWindowRect(targetWindow, out groupedBounds), "无法读取格子组标题栏坐标");
        var screen = Screen.FromHandle(targetWindow);
        var header = new Point(groupedBounds.Right - Native.Scale(screen, 9), groupedBounds.Top + Native.Scale(screen, 17));
        Require(HitPid(header) == lease.Renderer.Pid, "格子组标题栏被其他窗口遮挡");
        SetCursorPos(header.X, header.Y);
        mouse_event(8, 0, 0, 0, UIntPtr.Zero);
        mouse_event(16, 0, 0, 0, UIntPtr.Zero);
        InvokeOrClick(FindRendererMenuItem(lease.Renderer.Pid, "移出格子组", "Remove from widget group"));
        Wait(() =>
        {
            var detached = new GridStore(root).State.Boxes;
            return detached.Count == 2 && detached.Any(box => box.Id == target.Id && box.Active == target.Active) &&
                detached.Any(box => box.Id != target.Id && box.Active == sourceTab && box.Current().Items.Contains(document));
        }, 10000, "从菜单拆出标签后没有恢复两个独立格子",
            () => GridRendererRequestSummary(root, lease.RendererSession));
        VerifyActiveRenderer(root, renderer, lease, "产品接管测试", 2);
        Trace("GRID_RENDERER_GROUP_PASS");
    }

    private static void OpenRendererGroupMenu(IntPtr window, int rendererPid)
    {
        var surface = AutomationElement.FromHandle(window);
        var titleIds = new OrCondition(new[] { "TitleText", "CompactTitleText", "OverlayTitleText" }
            .Select(id => (Condition)new PropertyCondition(AutomationElement.AutomationIdProperty, id)).ToArray());
        AutomationElement title = null;
        Wait(() =>
        {
            title = surface.FindAll(TreeScope.Descendants, titleIds).Cast<AutomationElement>()
                .FirstOrDefault(element => !element.Current.IsOffscreen && !element.Current.BoundingRectangle.IsEmpty);
            return title != null;
        }, 8000, "找不到可点击的格子标题");
        var bounds = title.Current.BoundingRectangle;
        Require(HitPid(new Point((int)(bounds.Left + bounds.Width / 2), (int)(bounds.Top + bounds.Height / 2))) == rendererPid,
            "格子标题被其他窗口遮挡");
        ClickAt(title, true);
    }

    private static string GridRendererRequestSummary(string root, string session)
    {
        var directory = Path.Combine(root, "deskbox-renderer-" + session);
        var request = LocalJson.TryRead<GridRenderRequest>(Path.Combine(directory, "request.json"));
        var state = LocalJson.TryRead<GridRenderState>(Path.Combine(directory, "state.json"));
        string action = request != null ? request.Action : state == null ? null : state.LastAction;
        return action == null ? "界面未提交请求" :
            action + " · " + (state == null ? "无状态回执" : state.Error ?? "无拒绝记录");
    }

    private static AutomationElement FindRendererMenuItem(int rendererPid, params string[] names)
    {
        var nameConditions = names.Select(name => (Condition)new PropertyCondition(AutomationElement.NameProperty, name)).ToArray();
        var filter = new AndCondition(new PropertyCondition(AutomationElement.ProcessIdProperty, rendererPid),
            new PropertyCondition(AutomationElement.ControlTypeProperty, System.Windows.Automation.ControlType.MenuItem),
            nameConditions.Length == 1 ? nameConditions[0] : new OrCondition(nameConditions));
        AutomationElement result = null;
        Wait(() => (result = AutomationElement.RootElement.FindFirst(TreeScope.Descendants, filter)) != null &&
            !result.Current.IsOffscreen, 8000, "未找到格子菜单项 " + names[0]);
        return result;
    }

    private static void InvokeOrClick(AutomationElement item)
    {
        object invoke;
        if (item.TryGetCurrentPattern(InvokePattern.Pattern, out invoke))
            ((InvokePattern)invoke).Invoke();
        else
            ClickAt(item, false);
    }

    private static WindowRect VerifyRendererPlacement(string root, GridLease lease, IntPtr window, string renderer,
        bool externalPointer, bool compact, Point? shift = null, string destinationMonitor = null)
    {
        WindowRect initial = new WindowRect();
        int expandedThreshold = Native.Scale(Screen.PrimaryScreen, 84);
        Wait(() => GetWindowRect(window, out initial) &&
            (initial.Bottom - initial.Top < expandedThreshold) == compact, 8000, "格子未进入待验证的展开或收起状态");
        Point start;
        if (compact)
        {
            // 折叠胶囊左侧图标是拖动区，中间标题用于悬停展开。
            start = new Point(initial.Left + Native.Scale(Screen.PrimaryScreen, 27),
                (initial.Top + initial.Bottom) / 2);
        }
        else
        {
            var title = AutomationElement.FromHandle(window).FindFirst(TreeScope.Descendants,
                new PropertyCondition(AutomationElement.AutomationIdProperty, "TitleText"));
            var header = title == null ? System.Windows.Rect.Empty : title.Current.BoundingRectangle;
            Require(!header.IsEmpty && !title.Current.IsOffscreen, "找不到展开格子的可见标题");
            start = new Point((int)(header.Left + header.Width / 2), (int)(header.Top + header.Height / 2));
        }
        Require(HitPid(start) == lease.Renderer.Pid, "无法点击格子标题栏");
        var movement = shift ?? new Point(-180, 125);
        var destination = new Point(start.X + movement.X, start.Y + movement.Y);
        var hit = AutomationElement.FromPoint(new System.Windows.Point(start.X, start.Y));
        var nativeHit = WindowFromPoint(start);
        var nativeClass = new StringBuilder(128);
        GetClassName(nativeHit, nativeClass, nativeClass.Capacity);
        UIntPtr hitCode;
        SendMessageTimeout(nativeHit, 0x84, UIntPtr.Zero,
            new IntPtr((start.Y << 16) | (start.X & 0xffff)), 2, 500, out hitCode);
        Trace("GRID_RENDERER_HIT " + hit.Current.Name + " / " + hit.Current.ClassName + " / " +
            hit.Current.AutomationId + " / " + nativeClass + " / " + unchecked((int)hitCode.ToUInt64()));
        Trace("GRID_RENDERER_MOVE " + start + " -> " + destination);
        if (externalPointer)
        {
            var bounds = Screen.PrimaryScreen.Bounds;
            Trace("GRID_RENDERER_AWAIT_HID " + start.X + " " + start.Y + " " + destination.X + " " + destination.Y +
                " " + bounds.Width + " " + bounds.Height);
        }
        else
            DragWindowTitle(window, initial, start, destination);
        Wait(() =>
        {
            WindowRect current;
            return !Native.IsWindow(window) || GetWindowRect(window, out current) &&
                Math.Abs(initial.Left - current.Left) > 100 && Math.Abs(initial.Top - current.Top) > 80;
        }, externalPointer ? 45000 : 5000, "鼠标未能拖动格子的可见标题栏");
        Wait(() => new GridStore(root).State.Layouts.Values.SelectMany(profile => profile.Values)
            .Any(position => destinationMonitor == null || position.Monitor == destinationMonitor),
                10000, "手动拖动的格子位置没有写入目标显示器布局");
        var placed = VerifyActiveRenderer(root, renderer, lease);
        Require(placed == window, "保存位置后重建了格子窗口");
        WindowRect rect;
        Require(GetWindowRect(placed, out rect), "保存位置后无法读取格子坐标");
        var expected = new Point(initial.Left + movement.X, initial.Top + movement.Y);
        Require(Math.Abs(expected.X - rect.Left) < 25 && Math.Abs(expected.Y - rect.Top) < 25,
            "保存的格子位置偏离拖动终点 · 预期 " + expected + " · 实际 " + new Point(rect.Left, rect.Top));
        Require((rect.Bottom - rect.Top < expandedThreshold) == compact &&
            new GridStore(root).State.Boxes.Single().Collapsed == compact,
            "拖动改变了格子的展开或收起状态");
        Trace("GRID_RENDERER_POSITION_PASS");
        return rect;
    }

    private static void DragWindowTitle(IntPtr window, WindowRect initial, Point start, Point destination)
    {
        SetCursorPos(start.X, start.Y);
        Thread.Sleep(160);
        mouse_event(2, 0, 0, 0, UIntPtr.Zero);
        try
        {
            int maxX = 0, maxY = 0;
            for (int step = 1; step <= 14; step++)
            {
                SetCursorPos(start.X + (destination.X - start.X) * step / 14,
                    start.Y + (destination.Y - start.Y) * step / 14);
                Thread.Sleep(55);
                WindowRect current;
                if (GetWindowRect(window, out current))
                {
                    maxX = Math.Max(maxX, Math.Abs(initial.Left - current.Left));
                    maxY = Math.Max(maxY, Math.Abs(initial.Top - current.Top));
                }
            }
            Trace("GRID_RENDERER_MOVE_OBSERVED " + maxX + "," + maxY);
        }
        finally { mouse_event(4, 0, 0, 0, UIntPtr.Zero); }
    }

    private static void DragToRenderer(string root, int productPid, IntPtr window, Point origin,
        string path, Point header, int collapsedHeight, bool windowEdge = false)
    {
        Wait(() => ShellIcon(productPid, path, origin) != null, 5500, "拖放前原坐标没有命中桌面文件");
        SetCursorPos(origin.X, origin.Y);
        Thread.Sleep(180);
        mouse_event(2, 0, 0, 0, UIntPtr.Zero);
        try
        {
            SetCursorPos(origin.X + 11, origin.Y);
            Thread.Sleep(170);
            for (int step = 1; step <= 18; step++)
            {
                SetCursorPos(origin.X + (header.X - origin.X) * step / 18, origin.Y + (header.Y - origin.Y) * step / 18);
                Thread.Sleep(70);
            }
            WindowRect expanded = new WindowRect();
            Wait(() => GetWindowRect(window, out expanded) && expanded.Bottom - expanded.Top > collapsedHeight + 36,
                6000, "拖放经过标题条时格子未展开");
            var target = new Point(windowEdge ? expanded.Right - 4 : expanded.Left + (expanded.Right - expanded.Left) * 2 / 3,
                expanded.Top + Math.Min(100, (expanded.Bottom - expanded.Top) / 2));
            SetCursorPos(target.X, target.Y);
            Trace("GRID_FILE_DROP_TARGET " + Path.GetExtension(path) + " " + target + " " + HitPid(target));
            Thread.Sleep(450);
        }
        finally { mouse_event(4, 0, 0, 0, UIntPtr.Zero); }
        Wait(() => GridStore.ReadLayout(Path.Combine(root, "layout.json")).Boxes[0].Current().Items.Contains(path),
            8500, "系统鼠标拖放未保存原地引用 · " + Path.GetExtension(path));
        var lease = new Recovery(root).Current();
        Wait(() => FileViewReady(root, lease) && ShellIcon(productPid, path, origin) == null, 10000,
            "桌面原生列表和格子仍重复显示同一个项目");
    }

    private static void VerifyModel(string root)
    {
        var fixtures = Path.Combine(root, "fixtures");
        Directory.CreateDirectory(fixtures);
        string document = Path.Combine(fixtures, "测试文件.pdf");
        string shortcut = Path.Combine(fixtures, "Shortcut.lnk");
        File.WriteAllText(document, "document fixture");
        File.WriteAllText(shortcut, "shortcut fixture");
        string old = Fingerprint(document, shortcut);
        var store = new GridStore(root);
        string first = null, second = null, tab = null;
        store.Change(state =>
        {
            var a = state.Add("文档", null);
            a.UseCustomOpacity = true;
            a.Opacity = 65;
            a.Current().Rules = "*.pdf";
            first = a.Id; tab = a.Current().Id;
            second = state.Add("快捷方式", fixtures).Id;
            state.Attach(tab, new[] { document, shortcut });
            GridPreferences.Set(state, "ShowFileExtensions", "true");
            GridPreferences.Set(state, "WidgetCapsuleBarPlacement", "Bottom");
            GridPreferences.Set(state, "WidgetMaterialType", "Acrylic");
            GridPreferences.Set(state, "WidgetOpacity", "0.75");
            GridPreferences.Set(state, "WidgetMaterialIntensity", "0.55");
            state.NewWidgetMonitor = "@cursor";
            state.Place("双屏", first, new GridPosition { Monitor = "副屏", X = .5, Y = .3 });
            state.Place("单屏", first, new GridPosition { Monitor = "主屏", X = .2, Y = .8 });
        });
        Require(GridState.Matches(store.State.Tabs().First(), "测试文件.PDF"), "规则匹配失败");
        Require(!GridState.Matches(store.State.Tabs().First(), "测试文件.doc"), "规则匹配错误");
        string backup = Path.Combine(root, "export.json");
        store.Export(backup);
        var imported = GridStore.ReadLayout(backup);
        foreach (var saved in new[] { imported, new GridStore(root).State })
        {
            var custom = saved.Boxes.Single(box => box.Id == first);
            Require(saved.Preferences["WidgetMaterialType"] == "Acrylic" &&
                saved.Preferences["WidgetOpacity"] == "0.75" && saved.Preferences["WidgetMaterialIntensity"] == "0.55" &&
                custom.UseCustomOpacity && custom.Opacity == 65 &&
                !saved.Boxes.Single(box => box.Id == second).UseCustomOpacity, "重开或导出后格子材质、强度或透明度覆盖丢失");
        }
        Require(imported.Tabs().First().Items.Count == 2, "备份丢失引用");
        var reordered = LocalJson.Copy(imported);
        var orderedTab = reordered.Tabs().First();
        string third = Path.Combine(fixtures, "第三项.txt"), absent = Path.Combine(fixtures, "暂时缺失.lnk");
        orderedTab.Items.AddRange(new[] { third, absent });
        orderedTab.ChangeSort("name");
        reordered.Attach(tab, new[] { shortcut, third }, document, new[] { document, third, shortcut });
        Require(orderedTab.Sort == "manual" && orderedTab.Items.SequenceEqual(new[] { third, shortcut, document, absent }),
            "多选拖排未按可见顺序移动或丢失暂时缺失的引用");
        var legacy = new GridBox { Opacity = 60 };
        Require(legacy.OpacityOverride == 60 && new GridBox().OpacityOverride == null, "旧版单格不透明度兼容读取失败");
        var opacity = new GridRenderRequest { Box = first, Tab = tab, Setting = "opacity" };
        foreach (var value in new[] { "35", "100", "90", null, "65" })
        {
            opacity.Value = value;
            GridRendererSession.ApplySetting(store, opacity, new GridDisplayInfo[0], allowHidden: true);
            var saved = new GridStore(root).State;
            Require(saved.Boxes.Single(box => box.Id == first).OpacityOverride == (value == null ? (int?)null : int.Parse(value)) &&
                saved.Boxes.Single(box => box.Id == second).OpacityOverride == null &&
                saved.Preferences["WidgetMaterialType"] == "Acrylic" && saved.Preferences["WidgetOpacity"] == "0.75" &&
                saved.Preferences["WidgetMaterialIntensity"] == "0.55", "单格跟随与独立设置串改了材质或其他格子");
        }
        foreach (var value in new[] { "34", "101", "50.5", "" })
        {
            opacity.Value = value;
            bool refused = false;
            try { GridRendererSession.ApplySetting(store, opacity, new GridDisplayInfo[0]); }
            catch (InvalidOperationException) { refused = true; }
            Require(refused && new GridStore(root).State.Boxes.Single(box => box.Id == first).OpacityOverride == 65,
                "单格不透明度越界后不应更新布局");
        }
        Require(imported.Preferences["ShowFileExtensions"] == "true" &&
            imported.Preferences["WidgetCapsuleBarPlacement"] == "Bottom" &&
            imported.NewWidgetMonitor == "@cursor", "备份丢失格子全局设置");
        Require(!GridPreferences.Accepts("WidgetCapsuleBarPlacement", "Invalid") &&
            !GridPreferences.Accepts("WidgetOpacity", "101") &&
            !GridPreferences.Accepts("WidgetMaterialType", "Unknown") &&
            !GridPreferences.Accepts("WidgetMaterialIntensity", "1.01") &&
            !GridPreferences.Accepts("WidgetBackgroundUnifiedImage", @"..\background.png"), "错误设置值通过了校验");
        Require(imported.Position("双屏", first, new[] { "主屏", "副屏" }).Monitor == "副屏", "双屏布局丢失");
        Require(imported.Position("单屏", first, new[] { "主屏" }).Monitor == "主屏", "单屏布局丢失");
        store.Change(state => state.MoveTab(first, tab, second), true);
        Require(store.State.Boxes.Count == 1 && store.State.Boxes[0].Tabs.Count == 2, "合并标签组失败");
        store.Change(state => state.MoveTab(second, tab, null));
        Require(store.State.Boxes.Count == 2, "拆分标签组失败");
        Require(store.Undo() && store.State.Boxes.Any(box => box.Id == first), "撤销失败");
        store.Change(state => state.Release(new[] { shortcut }));
        Require(new GridStore(root).State.Tabs().First().Items.SequenceEqual(new[] { document }), "重开后分组内容错误");
        var matches = SearchIndex.Find("测试文件", new[] { document, shortcut }, true, false, null);
        Require(matches.Items.Count == 1 && matches.Items[0].Path == document, "检索测试文件失败");
        Require(Fingerprint(document, shortcut) == old, "仅更新分组时文件路径或内容变化");
        VerifyLayoutSnapshot(Path.Combine(root, "snapshots"), document);
        VerifyBackupConfirmation(Path.Combine(root, "snapshot-confirm"));
        VerifyLayoutRecovery(Path.Combine(root, "broken-layout"), document);
        VerifyDesktopChanges(Path.Combine(root, "file-watch"));
        VerifyGridOptions(Path.Combine(root, "local-options"), document, shortcut);
        VerifyAutomaticBackups(Path.Combine(root, "timed"));
        VerifyDisplayPlan();
    }

    private static void VerifyGridOptions(string root, string document, string shortcut)
    {
        Directory.CreateDirectory(root);
        var options = new GridLocalOptions().Change("visibility-shortcut", "F7")
            .Change("search-shortcut", "Ctrl+Shift+F").Change("search-limit", "30");
        foreach (var invalid in new[] { "F7", "F12", "A", "Ctrl+C", "Win+D", "Ctrl+Ctrl+F", "F01", "Alt+Tab",
            "Alt+F4", "Ctrl+F4", "Shift+F10" })
        {
            bool rejected = false;
            try { options.Change("search-shortcut", invalid); } catch (InvalidOperationException) { rejected = true; }
            Require(rejected && options.SearchShortcut == "Ctrl+Shift+F", "错误或冲突的快捷键替换了已有设置");
        }
        string value;
        Require(SearchCalculation.TryCalculate("=（2.5 + 0.1）×4 - 50%", out value) && value == "9.9" &&
            SearchCalculation.TryCalculate("1 + -2*3", out value) && value == "-5", "算式优先级或十进制精度错误");
        Require(SearchCalculation.TryCalculate("=2026−12−14", out value) && value == "2000", "显式减法识别失败");
        foreach (var invalid in new[] { "1/0", "1+2x", "=()", "=12 34", ">(1+2)", "2026-12-14", "2026/6/8", new string('9', 80) + "+1" })
            Require(!SearchCalculation.TryCalculate(invalid, out value), "接受了无效算式");
        var local = new[] { document, shortcut, document.ToUpperInvariant(), root };
        int firstBatch = 0;
        var files = SearchIndex.Find("", local, true, false, null, options, "file", rows => firstBatch = rows.Length);
        Require(firstBatch == 1 && files.Items.Single().Path == document &&
            SearchIndex.Find("", local, true, false, null, options, "app").Items.Single().Path == shortcut &&
            SearchIndex.Find("", local, true, false, null, options, "folder").Items.Single().Path == root,
            "类别、首批搜索结果或路径去重错误");
        bool cancelled = false;
        try { SearchIndex.Find("", local, true, false, null, options, "all", null, new System.Threading.CancellationToken(true)); }
        catch (OperationCanceledException) { cancelled = true; }
        Require(cancelled && GridState.MatchName("*.L?K", "示例.lnk") &&
            !GridState.MatchName(string.Concat(Enumerable.Repeat("*a", 180)) + "z", new string('a', 220)),
            "搜索取消或通配符边界错误");
        var limited = options.Change("search-start-menu", "false").Change("search-folders", "false");
        int batches = 0;
        var batch = SearchIndex.Find("", new[] { document, document.ToUpperInvariant(), Path.Combine(root, "不存在.txt") },
            false, false, Path.Combine(root, "missing-es.exe"), limited, "all", rows => batches++);
        Require(batches == 1 && batch.Items.Single().Path == document && batch.Note == "Everything 不可用",
            "本地结果重复推送、收录失效路径或补充来源失败时丢失结果");
        using (var stop = new CancellationTokenSource())
        {
            cancelled = false;
            try { SearchIndex.Find("", local, true, false, null, options, "all", rows => stop.Cancel(), stop.Token); }
            catch (OperationCanceledException) { cancelled = true; }
            Require(cancelled, "搜索词变化后仍沿用上一次的检索");
        }
    }

    private static void VerifyAutomaticBackups(string root)
    {
        var store = new GridStore(root);
        var options = new GridLocalOptions();
        store.Change(state => state.Add("初始", null));
        var now = DateTime.UtcNow;
        Require(!store.BackupIfDue(options, now), "定时快照不应默认开启");
        options = options.Change("backup-hours", "1");
        Require(store.BackupIfDue(options, DateTime.UtcNow), "首次快照未创建");
        var original = store.AutomaticBackups().Single();
        Require(!store.BackupIfDue(options, DateTime.UtcNow.AddHours(2)), "没有修改的布局重复生成快照");
        for (int i = 1; i <= 3; i++)
        {
            store.Change(state => state.Boxes.Single().Current().Name = "变更" + i);
            Require(!store.BackupIfDue(options, DateTime.UtcNow), "未到间隔就轮换了快照");
            foreach (var entry in store.AutomaticBackups())
                File.SetLastWriteTimeUtc(entry.File, DateTime.Parse(entry.Time).ToUniversalTime().AddHours(-2));
            Require(store.BackupIfDue(options, DateTime.UtcNow), "到期未备份变更后的布局");
        }
        var candidates = store.AutomaticBackups();
        Require(candidates.Length == 3 && candidates.All(item => item.Count == 1), "定时快照未限制份数");
        bool stale = false;
        try { store.RestoreTimed(original.Id); } catch (InvalidOperationException) { stale = true; }
        Require(stale, "轮换后旧确认仍可恢复布局");
        store.Change(state => state.IncludePublic = true);
        store.RestoreTimed(candidates.Last().Id);
        Require(store.State.Boxes.Single().Current().Name == "变更1" && store.State.IncludePublic &&
            store.Undo() && store.State.Boxes.Single().Current().Name == "变更3", "恢复快照改变本机权限或无法撤销");
        var swapped = candidates.Last();
        var stamp = File.GetLastWriteTimeUtc(swapped.File);
        store.Export(swapped.File);
        File.SetLastWriteTimeUtc(swapped.File, stamp);
        stale = false;
        try { store.RestoreTimed(swapped.Id); } catch (InvalidOperationException) { stale = true; }
        Require(stale && !store.BackupIfDue(options, now.AddHours(-1)), "同时间替换的快照仍可恢复，或时钟回拨时反复轮换");
        File.WriteAllText(Path.Combine(root, "layout.json"), "{");
        var damaged = new GridStore(root);
        Require(damaged.NeedsRecovery && !damaged.BackupIfDue(options, DateTime.UtcNow.AddDays(1)), "损坏布局仍在轮换快照");
        damaged.Recover("layout-recover-timed", candidates.First().Id);
        Require(!damaged.NeedsRecovery && !damaged.State.IncludePublic && !damaged.State.SearchIndexed &&
            damaged.State.Boxes.Single().Current().Name == "变更3", "未能用定时快照安全恢复损坏的布局");
    }

    private static void VerifySharedPrimary(string root)
    {
        Directory.CreateDirectory(root);
        var main = new GridDisplayInfo { Id = "内屏", Primary = true, Scale = 150, Work = new Rectangle(0, 0, 2560, 1528) };
        var home = new GridDisplayInfo { Id = "家", Scale = 150, Work = new Rectangle(-2560, 0, 2560, 1368) };
        var office = new GridDisplayInfo { Id = "公司", Work = new Rectangle(2560, 0, 1920, 1040) };
        var store = new GridStore(root);
        store.Change(state =>
        {
            for (int i = 0; i < 6; i++)
            {
                var box = state.Add("格子" + i, null);
                state.Place("B", box.Id, new GridPosition { Monitor = main.Id, Width = 314, Height = 450,
                    X = .50 + .24 * (i % 3), Y = i < 3 ? .03 : .87 });
                // 排在最前的旧组合只有四个位置，首格与完整布局的右上格重叠。
                if (i < 4) state.Place("A", box.Id, new GridPosition { Monitor = main.Id, X = .98, Y = .03 });
            }
        });
        Func<GridState, string, GridDisplayInfo[], GridRenderBox[]> plan = (state, key, screens) =>
            GridLayout.Place(state, screens, key, new Dictionary<string, Rectangle>(), "move");
        Func<GridRenderBox, Rectangle> bounds = b => new Rectangle(b.X, b.Y, b.Width, b.Height);
        var original = LocalJson.Encode(store.State);
        var baseline = plan(store.State, "B", new[] { main, office }).Select(bounds).ToArray();
        var current = plan(store.State, "A", new[] { home, main });
        Require(baseline.Distinct().Count() == 6 && baseline.All(r => r.Width == 471 && r.Height == 675 &&
            baseline.Count(other => r.IntersectsWith(other)) == 1) && current.Select(bounds).SequenceEqual(baseline) &&
            plan(store.State, "单屏", new[] { main }).Select(bounds).SequenceEqual(baseline) &&
            original.SequenceEqual(LocalJson.Encode(store.State)), "切换副屏混用旧位置、改变尺寸或写入了回落布局");

        string first = current[0].Box.Id;
        using (var renderer = new GridRendererSession(root))
        {
            renderer.Publish(current, new string[0], true, displays: new[] { home, main });
            var dir = Directory.GetDirectories(root, "deskbox-renderer-*").Single();
            var frame = LocalJson.Read<GridRenderState>(Path.Combine(dir, "state.json"));
            LocalJson.Write(Path.Combine(dir, "request.json"), new GridRenderRequest {
                Version = frame.Version, Session = frame.Session, Revision = frame.Revision, Id = GridState.NewId(),
                Action = "resize", Box = first, Bounds = new GridRenderBounds { Width = 450, Height = 600 } });
            Require(renderer.ApplyRequest(store, "A", (box, rect) => new GridPosition {
                Monitor = main.Id, Width = main.Logical(rect.Width), Height = main.Logical(rect.Height) }),
                "主屏缩放请求失败");
        }
        var saved = new GridStore(root).State;
        var resized = plan(saved, "B", new[] { main, office }).Select(bounds).ToArray();
        Require(resized[0] == new Rectangle(0, 0, 450, 600) && resized.Skip(1).SequenceEqual(baseline.Skip(1)) &&
            plan(saved, "单屏", new[] { main }).Select(bounds).SequenceEqual(resized), "重开后主屏编辑没有跨组合生效");
        saved.Place("B", first, new GridPosition { Monitor = office.Id, Width = 350, Height = 200 }, main.Id);
        Require(plan(saved, "B", new[] { main, office })[0].Display == office &&
            bounds(plan(saved, "单屏", new[] { main })[0]) == resized[0], "主动移到副屏或拔屏恢复主屏位置失败");
        var arranged = GridLayout.Place(saved, new[] { home, main }, "A", new Dictionary<string, Rectangle>(), "move", true);
        GridLayout.Save(saved, arranged, "A", false);
        Require(plan(saved, "单屏", new[] { main }).Select(bounds).SequenceEqual(arranged.Select(bounds)) &&
            plan(saved, "B", new[] { main, office })[0].Display == office, "自动排布没有共享主屏布局或覆盖了副屏");
        saved.RemoveBox(first);
        saved.Validate();
    }

    private static void VerifyDisplayPlan()
    {
        var state = GridState.Empty();
        var primary = new GridDisplayInfo { Id = "一", Primary = true, Work = new Rectangle(0, 0, 1440, 860) };
        var second = new GridDisplayInfo { Id = "二", Scale = 150, Work = new Rectangle(-1800, -300, 1800, 1080) };
        var hints = new Dictionary<string, Rectangle>();
        for (int i = 0; i < 6; i++) state.Add("测试" + i, null);
        var pinned = state.Boxes.First();
        pinned.PositionLocked = true;
        var last = state.Boxes.Last();
        last.BoundMonitor = second.Id;
        last.SetCollapseMode(GridBox.Expanded);
        state.Place("双屏", last.Id, new GridPosition { Monitor = second.Id, Width = 300, Height = 200, X = .5, Y = .2 });
        var screens = new[] { primary, second };
        var plan = GridLayout.Place(state, screens, "双屏", hints, "move");
        Require(plan.Last().Width == 450 && plan.Last().X < 0 && plan.Last().LogicalWidth == 300, "负坐标或混合缩放错误");
        foreach (var item in plan)
        {
            var area = new Rectangle(item.X, item.Y, item.Width, item.Height);
            Require(item.Display.Work.Contains(area) && !plan.Any(other => item != other &&
                area.IntersectsWith(new Rectangle(other.X, other.Y, other.Width, other.Height))),
                "初始排布超出工作区或遮挡另一个格子");
        }
        var offline = GridLayout.Place(state, new[] { primary }, "单屏", hints, "collapse").Last();
        Require(offline.Offline && offline.Box.Collapsed && !last.Collapsed && offline.X >= 0,
            "断屏临时收起污染了原格子或仍在离线屏幕上");
        var back = GridLayout.Place(state, screens, "双屏", hints, "move", true);
        Require(back.First().X == plan.First().X && back.First().Y == plan.First().Y, "自动排布改变了锁定格子");
        GridLayout.Save(state, back, "双屏", false);
        Require(!state.Layouts["双屏"].ContainsKey(pinned.Id), "排布覆盖了锁定位置");
        GridLayout.Save(state, back, "双屏", true);
        state.Validate();
        Require(state.Boxes.All(box => box.BoundMonitor != null) && last.BoundMonitor == second.Id, "按当前显示器固定格子失败");
        state.CapsuleBar = "Horizontal";
        var prior = state.Boxes.Select(box => box.Id).ToArray();
        state.OrderCapsules(new[] { prior[3], prior[1], prior[2] });
        Require(state.CapsuleOrder.SequenceEqual(new[] { prior[3], prior[1], prior[2] }) &&
            prior.SequenceEqual(state.Boxes.Select(box => box.Id)), "胶囊排序改变了归类优先级");
        foreach (string invalid in new[] { prior[0], prior[1], prior[5], "不存在" })
        {
            bool rejected = false;
            try { state.OrderCapsules(new[] { prior[1], invalid }); } catch (InvalidOperationException) { rejected = true; }
            Require(rejected, "胶囊排序接受了锁定、重复或始终展开的格子");
        }
        state.RemoveBox(prior[1]);
        state.Validate();
        Require(!state.CapsuleOrder.Contains(prior[1]), "移除格子后仍保留孤立胶囊顺序");
    }

    private static void VerifyDesktopChanges(string folder)
    {
        Directory.CreateDirectory(folder);
        var start = DateTime.UtcNow;
        using (var changes = new DesktopFileChanges(new[] { folder }))
        {
            Require(changes.ScanDue(start) && !changes.ScanDue(start.AddSeconds(2)),
                "空闲时仍反复扫描桌面");
            Require(!changes.ScanDue(start.AddSeconds(29)) && changes.ScanDue(start.AddSeconds(30)),
                "低频兜底检查时间错误");
            string path = Path.Combine(folder, "发现新文件.txt");
            File.WriteAllText(path, "isolated file notification");
            Require(System.Threading.SpinWait.SpinUntil(() => changes.ScanDue(start.AddSeconds(36)), 3000),
                "未收到新增文件通知");
            File.Move(path, Path.Combine(folder, "重命名.txt"));
            Require(System.Threading.SpinWait.SpinUntil(() => changes.ScanDue(start.AddSeconds(38)), 3000),
                "未收到更名通知");
        }
        using (var missing = new DesktopFileChanges(new[] { Path.Combine(folder, "missing") }))
            Require(missing.ScanDue(start) && missing.ScanDue(start.AddSeconds(2)),
                "不可监听的目录没有按原频率回退");

        var files = new DesktopFileTracker();
        var old = DesktopItem.FromPath(Path.Combine(folder, "重命名.txt"));
        var entries = new List<DesktopItem> { old };
        Require(files.Update(entries) && files.Contains(old.Id) && !files.Waiting, "关闭时新增文件进入了自动整理");
        files.Reset(entries, true);
        Require(!files.Update(entries) && !files.Waiting, "刚开启时旧文件被当成了新增文件");
        var fresh = DesktopItem.FromPath(Path.Combine(folder, "下载中.txt"));
        File.WriteAllText(fresh.Id, "first");
        entries.Add(fresh);
        Require(files.Update(entries) && files.Waiting && files.Stable(start, 4).Count == 0,
            "新增文件未进入稳定性检查");
        File.AppendAllText(fresh.Id, "more");
        Require(files.Stable(start.AddSeconds(4), 4).Count == 0 && files.Stable(start.AddSeconds(6), 4).Count == 0 &&
            files.Stable(start.AddSeconds(8), 4).Single().Id == fresh.Id && files.Waiting,
            "文件仍在写入时被提前整理或尚未保存就离开队列");
        files.Retry(new[] { fresh.Id }, start.AddSeconds(8));
        Require(files.Stable(start.AddSeconds(9), 4).Count == 0 &&
            files.Stable(start.AddSeconds(10), 4).Single().Id == fresh.Id, "保存失败后未延迟重试");
        files.Retry(new[] { fresh.Id }, start.AddSeconds(10));
        File.AppendAllText(fresh.Id, "changed");
        Require(files.Stable(start.AddSeconds(13), 4).Count == 0 && files.Stable(start.AddSeconds(14), 4).Count == 0 &&
            files.Stable(start.AddSeconds(18), 4).Single().Id == fresh.Id, "重试没有复查文件稳定性");
        files.Complete(new[] { fresh.Id });
        Require(!files.Waiting, "保存成功后仍重复整理");
        files.Reset(new[] { old }, true);
        files.Update(entries);
        files.Complete(new[] { fresh.Id });
        Require(!files.Waiting && !files.Update(entries), "已手动归类的项目仍在排队");
        files.Reset(new[] { old }, true);
        files.Update(entries);
        files.Reset(entries, false);
        files.Reset(entries, true);
        Require(!files.Waiting && files.Stable(start.AddHours(12), 4).Count == 0,
            "停止后重新启用沿用了上次待整理的项目");
    }

    private static void VerifyBackupConfirmation(string root)
    {
        var store = new GridStore(root);
        store.SaveSnapshot(null);
        store = new GridStore(root);
        Require(!store.NeedsRecovery && store.State.Boxes.Count == 0 && store.Snapshot.Count == 0,
            "全新环境先保存空快照导致重启进入布局恢复");
        store.Change(state => state.Add("快照", null));
        store.SaveSnapshot(store.Snapshot.Id);
        var token = store.Snapshot.Id;
        string snapshot = Path.Combine(root, "layout.snapshot.json");
        var stamp = File.GetLastWriteTimeUtc(snapshot);
        store.Change(state => state.Boxes[0].Current().Name = "改名");
        store.Export(snapshot);
        File.SetLastWriteTimeUtc(snapshot, stamp);
        store.Change(state => state.Boxes[0].Current().Name = "当前");
        bool saveBlocked = false, restoreBlocked = false;
        try { store.SaveSnapshot(token); } catch (InvalidOperationException) { saveBlocked = true; }
        try { store.RestoreSnapshot(token); } catch (InvalidOperationException) { restoreBlocked = true; }
        Require(saveBlocked && restoreBlocked && store.Snapshot.Id != token &&
            GridStore.ReadLayout(snapshot).Boxes.Single().Current().Name == "改名" &&
            new GridStore(root).State.Boxes.Single().Current().Name == "当前", "旧确认接受了同一时刻替换的快照");

        var missing = Directory.CreateDirectory(Path.Combine(root, "missing")).FullName;
        string layout = Path.Combine(missing, "layout.json"), backup = layout + ".bak";
        var imported = GridStore.ReadLayout(snapshot);
        imported.IncludePublic = imported.AutoSort = imported.SearchIndexed = true;
        LocalJson.Write(backup, imported);
        var recovery = new GridStore(missing);
        Require(recovery.NeedsRecovery && recovery.RecoveryBackup != null && !File.Exists(layout),
            "主文件丢失时直接套用了备份的本机授权");
        stamp = File.GetLastWriteTimeUtc(backup);
        imported.Boxes[0].Current().Name = "替换";
        LocalJson.Write(backup, imported);
        File.SetLastWriteTimeUtc(backup, stamp);
        restoreBlocked = false;
        try { recovery.Recover("layout-recover-backup", recovery.RecoveryBackup.Id); }
        catch (InvalidOperationException) { restoreBlocked = true; }
        Require(restoreBlocked && recovery.NeedsRecovery && !File.Exists(layout), "备份被替换后仍沿用旧确认");
        recovery.Recover("layout-reload", null);
        recovery.Recover("layout-recover-backup", recovery.RecoveryBackup.Id);
        var restored = new GridStore(missing).State;
        Require(restored.Boxes.Single().Current().Name == "替换" && !restored.IncludePublic &&
            !restored.AutoSort && !restored.SearchIndexed && File.Exists(backup), "主文件缺失时恢复错误或沿用了旧授权");

        // 编辑期间正常的只读占用很快解除，持续占用必须保留原状态并向调用方报错。
        using (var held = File.Open(layout, FileMode.Open, FileAccess.Read, FileShare.Read))
        {
            saveBlocked = false;
            try { recovery.Change(state => state.Boxes.Clear()); }
            catch (IOException) { saveBlocked = true; }
            Require(saveBlocked && recovery.State.Boxes.Count == 1 && GridStore.ReadLayout(layout).Boxes.Count == 1,
                "布局被占用时内存或磁盘状态被改写");
        }
        using (var held = File.Open(layout, FileMode.Open, FileAccess.Read, FileShare.Read))
        {
            var release = new Thread(() => { Thread.Sleep(15); held.Dispose(); });
            release.Start();
            try { recovery.Change(state => state.Boxes[0].Current().Name = "成功"); }
            finally { release.Join(); }
        }
        Require(new GridStore(missing).State.Boxes.Single().Current().Name == "成功", "短暂占用解除后未能保存");
    }

    private static void VerifyLayoutSnapshot(string root, string document)
    {
        var store = new GridStore(root);
        var original = Fingerprint(document);
        store.Change(state => {
            var box = state.Add("工作", null);
            state.Attach(box.Current().Id, new[] { document });
            box.UseCustomOpacity = true;
            box.Opacity = 45;
            GridPreferences.Set(state, "WidgetMaterialType", "Acrylic");
            GridPreferences.Set(state, "WidgetMaterialIntensity", "0.55");
            state.AutoSort = true;
            state.IncludePublic = true;
        });
        store.SaveSnapshot(null);
        string stamp = store.Snapshot.Id;
        Require(stamp != null, "未写入快照");
        store.Change(state => {
            state.Boxes[0].Opacity = 90;
            state.IncludePublic = state.AutoSort = state.SearchIndexed = false;
            GridPreferences.Set(state, "WidgetMaterialType", "Solid");
        });
        store = new GridStore(root);
        bool rejected = false;
        try { store.SaveSnapshot(null); } catch (InvalidOperationException) { rejected = true; }
        Require(rejected, "未确认即覆盖已有快照");
        store.RestoreSnapshot(stamp);
        var saved = new GridStore(root).State;
        Require(saved.Boxes[0].OpacityOverride == 45 && saved.Preferences["WidgetMaterialType"] == "Acrylic" &&
            saved.Preferences["WidgetMaterialIntensity"] == "0.55" && !saved.AutoSort && !saved.IncludePublic &&
            !saved.SearchIndexed && saved.Tabs().Single().Items.Single() == document, "快照恢复后外观、权限或文件引用不一致");
        Require(store.Undo() && store.State.Boxes[0].OpacityOverride == 90, "恢复快照未能撤销");
        store.Change(state => {
            state.AutoSort = state.IncludePublic = state.SearchIndexed = true;
            state.EverythingCli = Path.Combine(root, "es.exe");
        });
        store.RestoreSnapshot(stamp);
        store.Change(state => {
            state.AutoSort = state.IncludePublic = state.SearchIndexed = false;
            state.EverythingCli = null;
            GridPreferences.Set(state, "ShowFileExtensions", "true");
        });
        store = VerifyUndoPreservesSettings(store, root);
        store.SaveSnapshot(stamp);
        File.WriteAllText(Path.Combine(root, "layout.snapshot.json"), "{");
        rejected = false;
        try { store.RestoreSnapshot(store.Snapshot.Id); } catch (InvalidDataException) { rejected = true; }
        Require(rejected && new GridStore(root).State.Boxes[0].OpacityOverride == 90 &&
            Fingerprint(document) == original, "损坏快照影响现有布局或文件");
    }

    private static GridStore VerifyUndoPreservesSettings(GridStore store, string root)
    {
        Require(store.Undo() && !store.CanUndo, "恢复快照后的撤销状态错误");
        store = new GridStore(root);
        Require(!store.State.AutoSort && !store.State.IncludePublic && !store.State.SearchIndexed &&
            store.State.EverythingCli == null && store.State.Boxes[0].OpacityOverride == 90 &&
            store.State.Preferences["WidgetMaterialType"] == "Solid" &&
            store.State.Preferences["ShowFileExtensions"] == "true", "撤销覆盖了后来修改的独立选项");
        return store;
    }

    private static void VerifyLayoutRecovery(string root, string document)
    {
        var store = new GridStore(root);
        string layout = Path.Combine(root, "layout.json");
        string backup = layout + ".bak";
        string snapshot = Path.Combine(root, "layout.snapshot.json");
        var file = Fingerprint(document);
        store.Change(state => {
            var box = state.Add("快照", null);
            state.Attach(box.Current().Id, new[] { document });
            state.AutoSort = state.SearchIndexed = state.IncludePublic = true;
            state.EverythingCli = Path.Combine(root, "es.exe");
        });
        store.SaveSnapshot(null);
        store.Change(state => state.Boxes[0].Current().Name = "自动备份");
        store.Change(state => state.Boxes[0].Current().Name = "最后一次");
        var savedBackup = Fingerprint(backup);
        var savedSnapshot = Fingerprint(snapshot);
        using (var held = File.Open(layout, FileMode.Open, FileAccess.Read, FileShare.None))
        {
            store = new GridStore(root);
            Require(store.NeedsRecovery && store.RecoveryBlocked != null &&
                store.RecoveryBackup == null && store.RecoverySnapshot == null,
                "临时占用的布局被误判成可覆盖的损坏文件");
        }
        store.Recover("layout-reload", null);
        Require(!store.NeedsRecovery && store.State.Boxes.Single().Current().Name == "最后一次",
            "占用解除后未恢复读取原布局");
        File.WriteAllText(layout, "{\"Schema\":2,\"Boxes\":[]}");
        store = new GridStore(root);
        Require(store.NeedsRecovery && store.RecoveryBlocked != null && store.RecoveryBackup == null &&
            store.RecoverySnapshot == null, "不支持的布局版本不应提供覆盖操作");
        File.WriteAllText(layout, "{}");
        store.Recover("layout-reload", null);
        Require(store.NeedsRecovery && store.RecoveryBlocked == null && store.RecoveryBackup != null,
            "缺少格子列表的文件被当作有效的空布局");
        File.WriteAllText(layout, "{");
        store = new GridStore(root);
        Require(store.NeedsRecovery && store.RecoveryBackup != null && store.RecoverySnapshot != null,
            "主布局损坏时缺少可验证的恢复来源");
        bool rejected = false;
        try { store.Change(state => state.Add("禁止覆盖", null)); } catch (InvalidOperationException) { rejected = true; }
        Require(rejected && File.ReadAllText(layout) == "{", "空布局覆盖了损坏原件");
        rejected = false;
        try { store.Recover("layout-recover-backup", "旧版本"); } catch (InvalidOperationException) { rejected = true; }
        Require(rejected && File.ReadAllText(layout) == "{", "恢复时没有复核备份版本");
        store.Recover("layout-recover-backup", store.RecoveryBackup.Id);
        store = new GridStore(root);
        Require(!store.NeedsRecovery && store.State.Boxes.Single().Current().Name == "自动备份" &&
            !store.State.AutoSort && !store.State.IncludePublic && !store.State.SearchIndexed &&
            store.State.EverythingCli == null && Fingerprint(backup) == savedBackup && Fingerprint(snapshot) == savedSnapshot &&
            File.ReadAllText(Directory.GetFiles(root, "layout.json.damaged-*").Single()) == "{",
            "自动备份恢复后来源或损坏原件保护失败");
        File.WriteAllText(layout, "{\"Boxes\":null}");
        File.WriteAllText(backup, "{");
        store = new GridStore(root);
        Require(store.NeedsRecovery && store.RecoveryBackup == null, "结构无效的布局或损坏备份未被过滤");
        string stamp = store.RecoverySnapshot.Id;
        File.Copy(snapshot, layout, true);
        var repaired = Fingerprint(layout);
        rejected = false;
        try { store.Recover("layout-recover-snapshot", stamp); } catch (InvalidOperationException) { rejected = true; }
        Require(rejected && Fingerprint(layout) == repaired, "旧确认覆盖了其他途径修复的主布局");
        store.Recover("layout-reload", null);
        Require(!store.NeedsRecovery, "没有重新读取已修复的布局");
        File.WriteAllText(layout, "{");
        store = new GridStore(root);
        store.Recover("layout-recover-snapshot", store.RecoverySnapshot.Id);
        store = new GridStore(root);
        Require(store.State.Boxes.Single().Current().Name == "快照" &&
            store.State.Tabs().Single().Items.Single() == document && Fingerprint(document) == file &&
            Directory.GetFiles(root, "layout.json.damaged-*").Length == 2,
            "恢复快照改变了原文件或没有保留损坏的布局");
        store.ApplyLayout(GridStore.ReadLayout(snapshot));
        Require(!store.State.AutoSort && !store.State.IncludePublic && !store.State.SearchIndexed &&
            store.State.EverythingCli == null && store.Undo(), "导入布局重新启用了旧备份的整理或搜索来源");
        File.WriteAllText(layout, "{");
        File.WriteAllText(backup, "{}");
        File.WriteAllText(snapshot, "{");
        store = new GridStore(root);
        Require(store.NeedsRecovery && store.RecoveryBackup == null && store.RecoverySnapshot == null,
            "没有有效来源时不应提供恢复选项");
    }

    private static void VerifyDropHandoff(string root)
    {
        string desktop = Directory.CreateDirectory(Path.Combine(root, "desktop")).FullName;
        string link = Path.Combine(desktop, "应用.lnk"), doc = Path.Combine(desktop, "说明.txt");
        string fresh = Path.Combine(desktop, "刚刚创建.txt"), outside = Path.Combine(root, "未授权.txt");
        File.WriteAllText(link, "link");
        File.WriteAllText(doc, "doc");
        File.WriteAllText(outside, "outside");
        string original = Fingerprint(link, doc, outside);
        var store = new GridStore(root);
        store.Change(state => { state.Add("工作", null); state.Add("资料", null); });
        var tabs = store.State.Boxes.Select(box => box.Active).ToArray();
        int scans = 0;
        using (var renderer = new GridRendererSession(root, readDesktopFiles: () =>
        {
            scans++;
            return Directory.GetFileSystemEntries(desktop);
        }))
        {
            string session = Directory.GetDirectories(root, "deskbox-renderer-*").Single();
            Func<GridRenderState> read = () => LocalJson.Read<GridRenderState>(Path.Combine(session, "state.json"));
            Action<HashSet<string>> publish = confirmed => renderer.Publish(
                store.State.Boxes.Select(box => GridRenderBox.At(box, new Rectangle(0, 0, 324, 255))),
                Directory.GetFileSystemEntries(desktop), true,
                desktopItems: DesktopFolderView.Exclusions(store.State.Tabs(), new[] { desktop }), confirmed: confirmed);
            Func<string, int, long, string[], bool> submit = (action, index, revision, files) =>
            {
                var current = read();
                LocalJson.Write(Path.Combine(session, "request.json"), new GridRenderRequest {
                    Id = GridState.NewId(), Session = current.Session, Version = current.Version, Revision = revision,
                    Action = action, Tab = tabs[index], Target = action == "transfer" ? tabs[1 - index] : null, Paths = files });
                return renderer.ApplyRequest(store);
            };
            Func<int, long, string[], bool> drop = (index, revision, files) => submit("group", index, revision, files);
            publish(null);
            string layout = Path.Combine(root, "layout.json");
            using (File.Open(layout, FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                Require(!drop(0, read().Revision, new[] { link }), "没有写入布局却确认了拖入");
                var refused = read();
                Require(!string.IsNullOrEmpty(refused.Error) && !refused.DesktopDropPending &&
                    refused.Accepted.Length == 0 && !store.State.Tabs().Any(tab => tab.Items.Any()) &&
                    !GridStore.ReadLayout(layout).Tabs().Any(tab => tab.Items.Any()), "保存失败仍显示等待交接或改变了引用");
            }
            using (var held = File.Open(layout, FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                var release = new Thread(() => { Thread.Sleep(130); held.Dispose(); });
                release.Start();
                try { Require(drop(0, read().Revision, new[] { link }), "短暂占用解除后首次入格失败"); }
                finally { release.Join(); }
            }
            using (File.Open(Path.Combine(session, "state.json"), FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                publish(null);
                Require(!renderer.ApplyRequest(store) && !read().DesktopDropPending &&
                    new GridStore(root).State.Tabs().First().Items.Single() == link, "界面文件占用时不应丢失已保存的拖放");
            }
            Require(!renderer.ApplyRequest(store), "重发状态时重复执行了拖放");
            var pending = read();
            Require(pending.DesktopDropPending && pending.Accepted.Single() == link &&
                pending.Files.Contains(link) && pending.Boxes[0].Box.Current().Items.Count == 0 &&
                new GridStore(root).State.Boxes[0].Current().Items.Single() == link,
                "等待交接时移除了拖放许可、提前显示或丢失了原路径引用");
            string notified = Path.Combine(desktop, "通知先到.txt");
            File.WriteAllText(notified, "notification");
            renderer.PublishDesktopFiles(Directory.GetFileSystemEntries(desktop),
                DesktopFolderView.Exclusions(store.State.Tabs(), new[] { desktop }), null);
            Require(read().Files.Contains(notified) && drop(1, pending.Revision, new[] { link }),
                "等待筛选时目录通知打断了拖入另一格的操作");
            publish(null);
            var before = read().Revision;
            var confirmedLink = new HashSet<string> { link };
            renderer.PublishDesktopVisibility(null, "Windows 文件视图缺少格外图标。");
            var blocked = read();
            Require(blocked.DesktopDropPending && !string.IsNullOrEmpty(blocked.DesktopFilterError) &&
                blocked.Error == null && blocked.Accepted.Single() == link && blocked.Files.Contains(link) &&
                !blocked.Boxes[1].Box.Current().Items.Any(), "未区分保存失败与桌面筛选受阻");
            renderer.PublishDesktopVisibility(confirmedLink);
            Require(!read().DesktopDropPending && read().DesktopFilterError == null &&
                read().Boxes[1].Box.Current().Items.Single() == link &&
                drop(0, before, new[] { doc }), "筛选确认打断了正在拖入的第二个文件");
            publish(confirmedLink);
            var next = read();
            Require(!next.Boxes[0].Box.Current().Items.Any() && next.Boxes[1].Box.Current().Items.Single() == link &&
                scans == 0, "连续入格时其他图标消失或多余扫描");
            Require(!drop(0, before, new[] { link }), "真正的旧布局仍允许写入");
            renderer.PublishDesktopVisibility(null);
            Require(read().Boxes.All(b => b.Box.Current().Items.Count == 0) &&
                store.State.Tabs().Sum(t => t.Items.Count) == 2, "筛选暂时失效时重复显示或丢失了布局");
            renderer.PublishDesktopVisibility(new HashSet<string> { link, doc });
            Require(read().Boxes.All(b => b.Box.Current().Items.Count == 1), "筛选恢复后未恢复格内项目");
            File.WriteAllText(fresh, "fresh");
            Require(!drop(0, read().Revision, new[] { fresh, outside }) && scans == 1 && !read().DesktopDropPending &&
                !store.State.Tabs().Any(t => t.Items.Contains(fresh)), "误收未授权项目或只保存了部分多选");
            Require(drop(0, read().Revision, new[] { fresh }) && scans == 2 &&
                store.State.Boxes[0].Current().Items.SequenceEqual(new[] { doc, fresh }), "目录通知前无法拖入新图标");
            publish(new HashSet<string> { doc, link });
            before = read().Revision;
            var all = new HashSet<string> { doc, link, fresh };
            renderer.PublishDesktopVisibility(all);
            Require(submit("transfer", 0, before, new[] { doc }) &&
                store.State.Boxes[1].Current().Items.SequenceEqual(new[] { link, doc }), "筛选确认打断了跨格操作");
            publish(all);
            before = read().Revision;
            renderer.PublishDesktopVisibility(confirmedLink);
            Require(submit("release", 1, before, new[] { doc, link }), "重筛期间无法移出多选项目");
            publish(null);
            before = read().Revision;
            renderer.SetVisible(false);
            renderer.SetVisible(true);
            Require(!submit("release", 0, before, new[] { fresh }) &&
                submit("release", 0, read().Revision, new[] { fresh }), "显隐切换时错误处理过期操作");
            publish(null);
            Require(read().Boxes.All(b => b.Box.Current().Items.Count == 0) && read().Files.Length == 4 &&
                File.ReadAllText(notified) == "notification" &&
                Fingerprint(link, doc, outside) == original && File.ReadAllText(fresh) == "fresh", "移出时原文件、属性或引用异常");
            var hidden = Path.Combine(desktop, "隐藏.txt");
            File.WriteAllText(hidden, "hidden");
            File.SetAttributes(hidden, FileAttributes.Hidden);
            publish(null);
            using (File.Open(Path.Combine(session, "state.json"), FileMode.Open, FileAccess.Read, FileShare.Read))
                Require(!drop(0, read().Revision, new[] { doc, hidden }), "隐藏文件与普通文件一起拖入时未整批拒绝");
            Require(!renderer.ApplyRequest(store) && read().Error == References.Unavailable &&
                !store.State.Tabs().Any(t => t.Items.Any()) && (File.GetAttributes(hidden) & FileAttributes.Hidden) != 0,
                "文件被占用后丢失失败原因、部分添加或修改了原文件");
            Require(drop(0, read().Revision, new[] { doc }), "拒绝隐藏文件后无法重新添加");
            publish(null);
            using (File.Open(Path.Combine(session, "state.json"), FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                renderer.PublishDesktopVisibility(null, "稍后重试");
                renderer.PublishDesktopVisibility(new HashSet<string> { doc });
            }
            Require(!renderer.ApplyRequest(store) && !read().DesktopDropPending && read().DesktopFilterError == null &&
                read().Boxes[0].Box.Current().Items.Single() == doc && store.Undo() && !store.State.Tabs().Any(t => t.Items.Any()),
                "解锁后没有送达最新状态，或一次拖入生成多次撤销");
        }
    }

    private static void VerifyLargeGrid(string root)
    {
        Directory.CreateDirectory(root);
        var store = new GridStore(root);
        var paths = Enumerable.Range(0, 3600).Select(i =>
            @"C:\Grid\Desktop\" + new string('文', 203) + i.ToString("D4") + ".lnk").ToArray();
        store.Change(state => state.Attach(state.Add("大布局", null).Active, paths));
        using (var renderer = new GridRendererSession(root))
        {
            var ids = new HashSet<string>(paths, StringComparer.OrdinalIgnoreCase);
            var box = GridRenderBox.At(store.State.Boxes.Single(), new Rectangle(0, 0, 310, 250));
            renderer.Publish(new[] { box }, paths, true, desktopItems: ids);
            var file = Path.Combine(Directory.GetDirectories(root, "deskbox-renderer-*").Single(), "state.json");
            Require(LocalJson.Read<GridRenderState>(file).Files.Length == paths.Length, "等待筛选时缺少许可路径");
            renderer.PublishDesktopVisibility(ids);
            var frame = LocalJson.Read<GridRenderState>(file);
            Require(frame.Version == 2 && frame.Files.Length == 0 && frame.Boxes.Single().Box.Current().Items.SequenceEqual(paths) &&
                new FileInfo(file).Length < 4 * 1024 * 1024, "完成筛选后路径重复或顺序改变");
            frame.Accepted = paths;
            var large = Path.Combine(root, "large-state.json");
            LocalJson.Write(large, frame);
            Require(new FileInfo(large).Length > 4 * 1024 * 1024 &&
                LocalJson.Read<GridRenderState>(large).Accepted.SequenceEqual(paths), "大批量拖入确认未完整送达");
            bool refused = false;
            try { GridStore.ReadLayout(large); }
            catch (InvalidDataException) { refused = true; }
            Require(refused && new GridStore(root).State.Tabs().Single().Items.SequenceEqual(paths), "会话大小限制影响了布局读写");
        }
        using (var app = new GridApplication(root, true, null, hostRequests: root))
        {
            var host = new GridHostSettings(app, root, root);
            var box = app.Store.State.Boxes.Single();
            LocalJson.Write(Path.Combine(root, "request.json"), new GridHostRequest {
                Id = GridState.NewId(), Action = "read", Key = "release", Box = box.Id, Tab = box.Active });
            host.HandleRequest(null);
            var reply = LocalJson.Read<GridHostReply>(Path.Combine(root, "reply.json"));
            var choices = ((Dictionary<string, object>)reply.State)["Choices"] as System.Collections.IEnumerable;
            Require(reply.Error == null && choices.Cast<Dictionary<string, object>>()
                .Select(choice => (string)choice["Path"]).SequenceEqual(paths), "大布局的主设置移出列表缺少成员或顺序错误");
            app.ExitThread();
        }
        // 只拼接桌面候选路径，不读写真实桌面文件，也不创建桌面窗口。
        var desktop = ShellDesktop.Folders().FirstOrDefault();
        if (desktop == null) return;
        var outside = Path.Combine(desktop, GridState.NewId() + ".txt");
        var item = Path.Combine(desktop, GridState.NewId() + ".lnk");
        var display = GridState.Empty();
        var group = display.Add("已归类", null);
        display.Attach(group.Active, new[] { item });
        var sessionRoot = Path.Combine(root, "desktop-payload");
        using (var renderer = new GridRendererSession(sessionRoot, new WindowIdentity()))
        {
            var current = new HashSet<string>(new[] { item }, StringComparer.OrdinalIgnoreCase);
            renderer.Publish(new[] { GridRenderBox.At(group, new Rectangle(0, 0, 310, 250)) },
                new[] { item, outside }, true, desktopItems: current, confirmed: current);
            var file = Path.Combine(Directory.GetDirectories(sessionRoot, "deskbox-renderer-*").Single(), "state.json");
            var frame = LocalJson.Read<GridRenderState>(file);
            Require(frame.Files.Length == 0 && frame.Boxes.Single().Box.Current().Items.Single() == item &&
                !File.ReadAllText(file).Contains(Path.GetFileName(outside)), "快照重复写入格内成员或泄露格外桌面清单");
            renderer.PublishDesktopFiles(new[] { outside }, current, current);
            Require(!LocalJson.Read<GridRenderState>(file).Boxes.Single().Box.Current().Items.Any() &&
                group.Current().Items.Single() == item, "不可用成员被错误发布或丢失原引用");
        }
    }

    private static void VerifyAutoSortRetry(string root)
    {
        string path = Path.Combine(Directory.CreateDirectory(Path.Combine(root, "fixtures")).FullName, "新文件.txt");
        using (var app = new GridApplication(root, true, null, hostRequests: root))
        {
            app.Store.Change(state =>
            {
                state.AutoSort = true;
                state.Add("原规则", null).Current().Rules = "*.txt";
                var hidden = state.Add("隐藏目标", null);
                hidden.Hidden = true;
                hidden.Current().Rules = "*.txt";
            });
            var tracker = new DesktopFileTracker();
            tracker.Reset(new DesktopItem[0], true);
            File.WriteAllText(path, "sample");
            var files = new List<DesktopItem> { DesktopItem.FromPath(path) };
            var now = DateTime.UtcNow;
            Require(tracker.Update(files) && !app.AutoSort(tracker, now), "新增项目没有等待稳定");
            using (File.Open(Path.Combine(root, "layout.json"), FileMode.Open, FileAccess.Read, FileShare.Read))
                Require(!app.AutoSort(tracker, now.AddSeconds(5)) && tracker.Retrying, "保存失败后丢失自动整理任务");
            app.Store.Change(state => state.Boxes[0].Current().Rules = "*.csv");
            Require(!tracker.Update(files) && !app.AutoSort(tracker, now.AddSeconds(6)) &&
                app.AutoSort(tracker, now.AddSeconds(7)) && !tracker.Waiting &&
                new GridStore(root).State.Boxes.Single(box => box.Hidden).Current().Items.Single() == path &&
                File.ReadAllText(path) == "sample", "重试未重新匹配规则，或隐藏格子停止收纳");
            app.ExitThread();
        }
    }

    private static void VerifyRendererModel(string root)
    {
        Directory.CreateDirectory(root);
        string document = Path.Combine(root, "原路径.txt");
        string shortcut = Path.Combine(root, "原快捷方式.lnk");
        string unrelated = Path.Combine(root, "未授权.txt");
        File.WriteAllText(document, "document");
        File.WriteAllText(shortcut, "shortcut");
        File.WriteAllText(unrelated, "outside current list");
        string originals = Fingerprint(document, shortcut, unrelated);
        var store = new GridStore(root);
        string source = null, destination = null;
        store.Change(state =>
        {
            source = state.Add("原格子", null).Current().Id;
            destination = state.Add("目标格子", null).Current().Id;
            state.Attach(source, new[] { document, shortcut });
        });

        using (var renderer = new GridRendererSession(root))
        {
            Action publish = () => renderer.Publish(store.State.Boxes.Select(box =>
                GridRenderBox.At(box, new Rectangle(40, 50, 450, 375), new Size(300, 250))),
                new[] { document, shortcut }, true);
            publish();
            var session = Directory.GetDirectories(root, "deskbox-renderer-*").Single();
            string stateFile = Path.Combine(session, "state.json");
            string requestFile = Path.Combine(session, "request.json");
            var state = LocalJson.Read<GridRenderState>(stateFile);
            Require(state.Visible && state.Boxes.Length == 2 && state.Boxes[0].Box.Current().Id == source &&
                state.Boxes[0].Width == 450 && state.Boxes[0].LogicalWidth == 300 &&
                state.Boxes[1].Box.Current().Id == destination,
                "外部界面未收到实际格子布局和位置");

            var request = new GridRenderRequest
            {
                Version = state.Version, Session = state.Session, Revision = state.Revision,
                Id = Guid.NewGuid().ToString("N"), Action = "group", Tab = destination,
                Paths = new[] { document, shortcut }
            };
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store), "外部界面拖放未更新宿主布局");
            publish();
            Require(!File.Exists(requestFile) && !renderer.ApplyRequest(store), "空闲时仍重复读取旧的格子请求");
            LocalJson.Write(requestFile, request);
            Require(!renderer.ApplyRequest(store) && !File.Exists(requestFile) &&
                LocalJson.Read<GridRenderState>(stateFile).Error == null, "同一个拖放请求被重复处理");
            var accepted = LocalJson.Read<GridRenderState>(stateFile);
            var saved = new GridStore(root).State;
            Require(accepted.Completed == request.Id && accepted.Accepted.SequenceEqual(request.Paths) &&
                saved.Tabs().Single(tab => tab.Id == destination).Items.SequenceEqual(request.Paths) &&
                saved.Tabs().Single(tab => tab.Id == source).Items.Count == 0,
                "原路径分组没有持久化到同一份宿主布局");

            request.Id = Guid.NewGuid().ToString("N");
            request.Tab = source;
            LocalJson.Write(requestFile, request);
            Require(!renderer.ApplyRequest(store) && LocalJson.Read<GridRenderState>(stateFile).Error != null,
                "过期请求改写了新版布局");
            request.Id = Guid.NewGuid().ToString("N");
            request.Revision = accepted.Revision;
            request.Paths = new[] { unrelated };
            LocalJson.Write(requestFile, request);
            var rejectedWrite = File.GetLastWriteTimeUtc(requestFile);
            Require(!renderer.ApplyRequest(store) && LocalJson.Read<GridRenderState>(stateFile).Error != null,
                "外部界面加入了没有授权的路径");
            Require(LocalJson.Read<GridRenderState>(stateFile).Completed == request.Id,
                "拒绝未授权路径后没有确认对应的请求");

            request.Id = Guid.NewGuid().ToString("N");
            request.Tab = destination;
            request.Action = "release";
            request.Paths = new[] { document };
            LocalJson.Write(requestFile, request);
            // 短时间内两次替换可能得到同一写入时间，处理必须以请求 ID 为准。
            File.SetLastWriteTimeUtc(requestFile, rejectedWrite);
            Require(renderer.ApplyRequest(store), "与前一请求写入时间相同的移出分组操作未立即生效");
            publish();
            Require(LocalJson.Read<GridRenderState>(stateFile).Completed == request.Id && !renderer.ApplyRequest(store),
                "移出分组没有按请求 ID 确认，或重复执行了同一请求");
            Require(new GridStore(root).State.Tabs().Single(tab => tab.Id == destination)
                .Items.SequenceEqual(new[] { shortcut }) && Fingerprint(document, shortcut, unrelated) == originals,
                "外部界面移出分组修改了原文件或快捷方式");

            request.Id = GridState.NewId();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Action = "group";
            request.Paths = new[] { document };
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store), "为多选归类准备引用失败");
            publish();
            request.Id = GridState.NewId();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Action = "transfer";
            request.Target = source;
            request.Paths = new[] { shortcut, unrelated };
            LocalJson.Write(requestFile, request);
            Require(!renderer.ApplyRequest(store) && store.State.Tabs().First().Items.Count == 0, "过期多选部分改变了格子");
            request.Id = GridState.NewId();
            request.Paths = new[] { shortcut, document };
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && store.State.Tabs().First().Items.SequenceEqual(request.Paths) &&
                store.State.Tabs().Last().Items.Count == 0 && store.Undo() &&
                store.State.Tabs().Last().Items.SequenceEqual(request.Paths), "跨格批量归类或单步撤销失败");
            publish();
            request.Id = GridState.NewId();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Action = "release";
            request.Target = null;
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && store.State.Tabs().All(member => member.Items.Count == 0) &&
                store.Undo() && Fingerprint(document, shortcut, unrelated) == originals, "多选移出不能统一撤销或改变了原文件");
            store.Change(next => next.Release(new[] { document }));
            request.Paths = new[] { document };

            store.Change(next => next.CapsuleBar = "Horizontal");
            publish();
            request.Id = GridState.NewId();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Action = "capsule-order";
            request.CapsuleOrder = store.State.Boxes.Select(box => box.Id).Reverse().ToArray();
            request.Box = request.CapsuleOrder[0];
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && new GridStore(root).State.CapsuleOrder.SequenceEqual(request.CapsuleOrder) &&
                store.Undo() && store.State.CapsuleOrder.Count == 0, "胶囊拖排没有保存或无法撤销");
            request.CapsuleOrder = null;
            store.Change(next => next.CapsuleBar = null);

            var firstBox = store.State.Boxes.Single(box => box.Tabs.Any(tab => tab.Id == source));
            var secondBox = store.State.Boxes.Single(box => box.Tabs.Any(tab => tab.Id == destination));
            store.Change(next => next.MoveTab(secondBox.Id, destination, firstBox.Id));
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "activate";
            request.Box = firstBox.Id;
            request.Tab = source;
            request.Paths = null;
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && new GridStore(root).State.Boxes.Single().Active == source,
                "界面未保存当前标签");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "collapse";
            request.Collapsed = true;
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && new GridStore(root).State.Boxes.Single().Collapsed,
                "界面未保存折叠状态");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "collapse-mode";
            request.CollapseMode = GridBox.Expanded;
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && new GridStore(root).State.Boxes.Single().DisplayMode == GridBox.Expanded &&
                !new GridStore(root).State.Boxes.Single().Collapsed, "界面未保存始终展开模式");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "position";
            request.Bounds = new GridRenderBounds { X = -1480, Y = 75, Width = 450, Height = 375 };
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store, "mixed", (box, rect) =>
            {
                Require(box.Id == firstBox.Id && rect == new Rectangle(-1480, 75, 450, 375),
                    "格子没有保留副屏的实际坐标");
                return new GridPosition { Monitor = "second", X = 0.2, Y = 0.1, Width = 300, Height = 250 };
            }), "界面位置请求未生效");
            var placed = new GridStore(root).State.Position("mixed", firstBox.Id, new[] { "second" });
            Require(placed != null && placed.Monitor == "second" && placed.Width == 300 && placed.Height == 250,
                "界面的位置和缩放尺寸没有保存到对应屏幕组合");
            Require(new GridStore(root).State.Boxes.Single().DisplayMode == GridBox.Expanded,
                "保存位置覆盖了展开方式");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "detach";
            request.Tab = destination;
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && new GridStore(root).State.Boxes.Count == 2 &&
                Fingerprint(document, shortcut, unrelated) == originals, "拆出标签时没有保留路径或分组");
            publish();
            var detached = store.State.Boxes.Single(box => box.Id != firstBox.Id);
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "merge";
            request.Box = detached.Id;
            request.Target = firstBox.Id;
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store), "界面合并格子请求未生效");
            var merged = new GridStore(root).State;
            Require(merged.Boxes.Single().Tabs.Select(tab => tab.Id).SequenceEqual(new[] { source, destination }) &&
                merged.Boxes[0].Active == source && merged.Position("mixed", firstBox.Id, new[] { "second" }).Monitor == "second",
                "合组没有保留目标位置、当前标签或原标签顺序");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "reorder";
            request.Box = firstBox.Id;
            request.Tab = destination;
            request.Target = source;
            request.ExpectedTabs = new[] { source, destination };
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) &&
                new GridStore(root).State.Boxes.Single().Tabs.Select(tab => tab.Id).SequenceEqual(new[] { destination, source }) &&
                store.State.Boxes[0].Active == source && Fingerprint(document, shortcut, unrelated) == originals,
                "保存标签顺序时修改了当前标签、文件或快捷方式");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            LocalJson.Write(requestFile, request);
            Require(!renderer.ApplyRequest(store) && LocalJson.Read<GridRenderState>(stateFile).Error != null,
                "标签顺序变化后仍接受了旧拖放事件");
            Action<string, string> edit = (setting, value) =>
            {
                request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
                request.Id = Guid.NewGuid().ToString("N");
                request.Action = "edit";
                request.Box = firstBox.Id;
                request.Tab = destination;
                request.Setting = setting;
                request.Value = value;
                LocalJson.Write(requestFile, request);
                Require(renderer.ApplyRequest(store), "格子菜单设置未保存：" + setting);
                publish();
            };
            edit("name", "新标签名称");
            edit("list", "true");
            edit("stack", "true");
            edit("sort", "name");
            edit("sort", "name");
            edit("folder-open", "Embedded");
            edit("position-lock", "true");
            edit("size-lock", "false");
            edit("direction", "Up");
            edit("group-navigation", "Stack");
            edit("group-title", "TextOnly");
            edit("group-wheel", "false");
            edit("group-hover", "true");
            var updatedBox = new GridStore(root).State.Boxes.Single();
            var updatedTab = updatedBox.Tabs.Single(tab => tab.Id == destination);
            Require(updatedTab.Name == "新标签名称" && updatedTab.List && updatedTab.StackByType &&
                updatedTab.Sort == "name" && updatedTab.Descending && updatedTab.FolderOpen == "Embedded" &&
                updatedBox.LocksPosition && !updatedBox.LocksSize && updatedBox.ExpansionDirection == "Up" &&
                updatedBox.GroupNavigation == "Stack" && updatedBox.GroupTitleDisplay == "TextOnly" &&
                updatedBox.GroupWheel == false && updatedBox.GroupHover,
                "格子菜单设置重启后不一致");
            string members = string.Join(",", updatedBox.Tabs.Select(member => member.Id));
            edit("dissolve", members);
            var dissolved = new GridStore(root).State;
            Require(dissolved.Boxes.Count == updatedBox.Tabs.Count && dissolved.Boxes.All(item => item.Tabs.Count == 1) &&
                dissolved.Boxes.Single(item => item.Id == updatedBox.Id).Active == updatedBox.Active &&
                dissolved.Tabs().Select(member => member.Id).SequenceEqual(updatedBox.Tabs.Select(member => member.Id)) &&
                dissolved.Boxes.All(item => item.LocksPosition && item.ExpansionDirection == "Up") &&
                dissolved.Tabs().Single(member => member.Id == destination).Items.SequenceEqual(updatedTab.Items),
                "解散分组丢失标签、引用、顺序或原格子设置");
            Require(store.Undo() && store.State.Boxes.Single().Tabs.Count == updatedBox.Tabs.Count, "解散分组无法撤销");
            publish();
            edit("remove-box", members);
            Require(!new GridStore(root).State.Boxes.Any() && Fingerprint(document, shortcut, unrelated) == originals,
                "删除最后一组后残留格子或改变了原文件");
            Require(store.Undo() && store.State.Boxes.Single().Active == updatedBox.Active, "删除整组无法撤销");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "group";
            request.Paths = new[] { document };
            request.DisplayOrder = new[] { shortcut };
            request.Before = shortcut;
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && new GridStore(root).State.Tabs()
                .Single(tab => tab.Id == destination).Items.SequenceEqual(new[] { document, shortcut }) &&
                new GridStore(root).State.Tabs().Single(tab => tab.Id == destination).Sort == "manual",
                "从自动排序拖放后没有保存可见插入位置和手动顺序");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = GridState.NewId();
            request.Before = null;
            request.DisplayOrder = new[] { document, shortcut };
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && new GridStore(root).State.Tabs().Single(tab => tab.Id == destination)
                .Items.SequenceEqual(new[] { shortcut, document }), "格内拖到末尾没有保留手动顺序");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = GridState.NewId();
            request.Before = shortcut;
            request.DisplayOrder = new[] { shortcut, document };
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store) && new GridStore(root).State.Tabs().Single(tab => tab.Id == destination)
                .Items.SequenceEqual(new[] { document, shortcut }), "格内拖到首位没有保持引用");
            publish();
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = GridState.NewId();
            request.DisplayOrder = new[] { shortcut, unrelated };
            LocalJson.Write(requestFile, request);
            Require(!renderer.ApplyRequest(store) && LocalJson.Read<GridRenderState>(stateFile).Error != null,
                "拖排接受了不属于当前格子的锚点");
            request.Revision = LocalJson.Read<GridRenderState>(stateFile).Revision;
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "position";
            LocalJson.Write(requestFile, request);
            Func<GridBox, Rectangle, GridPosition> locate = (box, rect) =>
                new GridPosition { Monitor = "second", X = 0.2, Y = 0.1, Width = 350, Height = 220 };
            Require(!renderer.ApplyRequest(store, "mixed", locate) && LocalJson.Read<GridRenderState>(stateFile).Error != null,
                "锁定位置后仍能拖动");
            request.Id = Guid.NewGuid().ToString("N");
            request.Action = "resize";
            request.CapsuleWidth = 170;
            LocalJson.Write(requestFile, request);
            Require(renderer.ApplyRequest(store, "mixed", locate) && new GridStore(root).State.Boxes.Single().CapsuleWidth == 170,
                "锁定位置影响了调整大小，或未保存胶囊宽度");
            publish();
            edit("reset-width", null);
            edit("hidden", "true");
            Require(new GridStore(root).State.Boxes.Single().Hidden &&
                !new GridStore(root).State.Boxes.Single().CapsuleWidth.HasValue &&
                Fingerprint(document, shortcut, unrelated) == originals, "隐藏格子、恢复宽度或原文件保护失败");
            renderer.Dispose();
            var closed = LocalJson.Read<GridRenderState>(stateFile);
            Require(closed.Closing && !closed.Visible && closed.Session == state.Session &&
                closed.Revision > state.Revision && closed.Files.Length == 0 && closed.Boxes.Length == 0 &&
                closed.Accepted.Length == 0 && new FileInfo(stateFile).Length < 2048,
                "关闭通知保留了完整文件清单或破坏了会话标识");
        }
    }

    private static void LaunchPrivateDesktop(string root, string package = null, bool winui = false)
    {
        string name = "SoulDeskGridTest-" + Guid.NewGuid().ToString("N");
        IntPtr privateDesktop = CreateDesktop(name, IntPtr.Zero, IntPtr.Zero, 0, 0xC3, IntPtr.Zero);
        Require(privateDesktop != IntPtr.Zero, "无法创建隐藏的格子测试桌面 " + Marshal.GetLastWin32Error());
        try
        {
            string executable = System.Reflection.Assembly.GetExecutingAssembly().Location;
            var startup = new StartupInfo { Size = Marshal.SizeOf(typeof(StartupInfo)), Desktop = @"WinSta0\" + name };
            ProcessInfo process;
            string command = "\"" + executable + "\" --surface-child \"" + root + "\" " + name;
            if (winui) command += " --winui";
            if (package != null) command += " \"" + package + "\"";
            Require(CreateProcess(executable, new StringBuilder(command),
                IntPtr.Zero, IntPtr.Zero, false, 0, IntPtr.Zero, Path.GetDirectoryName(executable), ref startup, out process),
                "无法在隐藏桌面启动测试 " + Marshal.GetLastWin32Error());
            try
            {
                uint status;
                string failure = Path.Combine(root, "surface-error.txt");
                Require(WaitForSingleObject(process.Process, winui ? 68000u : 40000u) == 0 &&
                    GetExitCodeProcess(process.Process, out status) && status == 0 && File.Exists(Path.Combine(root, "surface-pass.json")),
                    "隐藏桌面验证失败" + (File.Exists(failure) ? " · " + File.ReadAllText(failure) : ""));
            }
            finally { CloseHandle(process.Thread); CloseHandle(process.Process); }
        }
        finally { CloseDesktop(privateDesktop); }
    }

    private static void VerifyPreviewPackage(string executable, string root)
    {
        Require(File.Exists(Path.Combine(root, "isolated-test-data.marker")), "缺少体验包的隔离标记");
        Require(!File.Exists(Path.Combine(root, "layout.json")), "需要全新解压的体验目录");
        var fixtureFiles = Directory.GetFiles(Path.Combine(root, "fixtures"), "*", SearchOption.AllDirectories);
        string originals = Fingerprint(fixtureFiles);
        using (var refused = Start(executable, ""))
            Require(refused.WaitForExit(5000) && refused.ExitCode == 2, "体验包允许绕过隔离参数");
        string script = Path.Combine(Path.GetDirectoryName(executable), "启动桌面格子体验.cmd");
        string arguments = "/d /c \"\"" + script + "\"\"";
        using (var launcher = Start(Path.Combine(Environment.SystemDirectory, "cmd.exe"), arguments))
            Require(launcher.WaitForExit(5000) && launcher.ExitCode == 0, "体验启动器未成功返回");
        int engineId = 0;
        var project = FindPreviewForm("项目文件 · SoulDesk", out engineId);
        int mappedId;
        var mapped = FindPreviewForm("资料目录 · SoulDesk", out mappedId);
        Require(engineId == mappedId, "两个示例格子未在同一体验进程显示");
        string assemblyPath;
        using (var engine = Process.GetProcessById(engineId))
        {
            Require(engine.Handle != IntPtr.Zero, "无法跟踪体验引擎的真实退出状态");
            assemblyPath = engine.MainModule.FileName;
            try
            {
                using (var hash = SHA256.Create())
                {
                    string sum = BitConverter.ToString(hash.ComputeHash(File.ReadAllBytes(assemblyPath))).Replace("-", "");
                    Require(sum.Equals(Path.GetFileNameWithoutExtension(assemblyPath), StringComparison.OrdinalIgnoreCase),
                        "实际启动的格子引擎与包内指纹不一致");
                }
                var saved = new GridStore(root).State;
                Require(saved.Boxes.Count == 2 && saved.Boxes[0].Current().Items.Count >= 2 && saved.Boxes[1].Collapsed,
                    "体验包没有初始化展开格子和折叠胶囊");
                Require(Fingerprint(fixtureFiles) == originals && new Recovery(root).Current() == null &&
                    !Directory.Exists(Path.Combine(root, "webview")) && !File.Exists(Path.Combine(root, "workbench.sqlite")),
                    "体验启动触碰了样本文件、Explorer 交接或组件宿主");
                SavePreviewImage(root, project, mapped);
                using (var launcher = Start(Path.Combine(Environment.SystemDirectory, "cmd.exe"), arguments))
                    Require(launcher.WaitForExit(5000) && launcher.ExitCode == 0, "再次打开体验版失败");
                int managerId;
                var manager = FindPreviewForm("SoulDesk · 桌面格子", out managerId);
                Require(managerId == engineId, "再次运行体验启动器创建了重复实例");
                Require(PostMessage(manager, 0x0112, new IntPtr(0xF060), IntPtr.Zero) && engine.WaitForExit(6500),
                    "关闭体验管理窗口时引擎未正常退出");
                Require(engine.ExitCode == 0 && !File.Exists(Path.Combine(root, "last-error.json")), "退出体验时记录了异常");
            }
            finally
            {
                if (!engine.HasExited && assemblyPath.StartsWith(Path.Combine(root, "bin") + "\\", StringComparison.OrdinalIgnoreCase))
                    engine.Kill();
            }
        }
    }

    private static IntPtr FindPreviewForm(string title, out int process)
    {
        IntPtr found = IntPtr.Zero;
        uint owner = 0;
        Wait(() =>
        {
            Native.EnumWindows((handle, _) =>
            {
                if (!Native.IsWindowVisible(handle) || Title(handle) != title)
                    return true;
                found = handle;
                Native.GetWindowThreadProcessId(handle, out owner);
                return false;
            }, IntPtr.Zero);
            return found != IntPtr.Zero;
        }, 9000, "体验包没有显示 " + title);
        process = (int)owner;
        return found;
    }

    private static void SavePreviewImage(string root, IntPtr project, IntPtr mapped)
    {
        // 用独立桌面的两个格子窗口渲染预览，截图不读取主桌面。
        using (var image = new Bitmap(390, 310))
        using (var graphics = Graphics.FromImage(image))
        {
            using (var background = new System.Drawing.Drawing2D.LinearGradientBrush(
                new Rectangle(Point.Empty, image.Size), Color.FromArgb(45, 67, 75), Color.FromArgb(16, 30, 38), 70f))
                graphics.FillRectangle(background, 0, 0, image.Width, image.Height);
            DrawPreviewForm(graphics, project, new Point(26, 23), false);
            DrawPreviewForm(graphics, mapped, new Point(26, 242), true);
            image.Save(Path.Combine(root, "grid-preview.png"));
        }
    }

    private static void DrawPreviewForm(Graphics output, IntPtr window, Point at, bool capsule)
    {
        WindowRect bounds;
        if (!GetWindowRect(window, out bounds)) return;
        int width = bounds.Right - bounds.Left, height = bounds.Bottom - bounds.Top;
        if (width < 2 || height < 2) return;
        using (var image = new Bitmap(width, height))
        using (var graphics = Graphics.FromImage(image))
        {
            IntPtr dc = graphics.GetHdc();
            bool rendered;
            try { rendered = PrintWindow(window, dc, 0x2); }
            finally { graphics.ReleaseHdc(dc); }
            Require(rendered, "未能在隔离桌面绘制格子");
            int displayWidth = Math.Min(width, 335);
            var target = new Rectangle(at, new Size(displayWidth, height * displayWidth / width));
            var saved = output.Save();
            using (var mask = GridLook.Rounded(target, capsule ? target.Height / 2 : 14))
                output.SetClip(mask);
            output.DrawImage(image, target);
            output.Restore(saved);
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WindowRect { internal int Left, Top, Right, Bottom; }

    [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr window, out WindowRect bounds);
    [DllImport("user32.dll")] private static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("dwmapi.dll")] private static extern int DwmGetWindowAttribute(IntPtr window, int attribute, out int value, int size);
    [DllImport("user32.dll")] private static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);

    private static void VerifyHostedActions(string root)
    {
        var fixtures = Directory.CreateDirectory(Path.Combine(root, "fixtures")).FullName;
        var shortcut = Path.Combine(fixtures, "启动.lnk");
        var document = Path.Combine(fixtures, "清单.txt");
        File.WriteAllText(shortcut, "sample shortcut");
        File.WriteAllText(document, "sample document");
        string original = Fingerprint(document, shortcut);
        using (var app = new GridApplication(root, true, null, hostRequests: root))
        {
            var host = new GridHostSettings(app, root, root);
            Func<GridHostRequest, bool, string> send = (request, fail) =>
            {
                request.Id = GridState.NewId();
                LocalJson.Write(Path.Combine(root, "request.json"), request);
                host.HandleRequest(null);
                var reply = LocalJson.Read<Dictionary<string, object>>(Path.Combine(root, "reply.json"));
                Require((string)reply["Id"] == request.Id && (reply["Error"] != null) == fail,
                    "主设置操作结果不符 " + request.Key + " " + reply["Error"]);
                return new JavaScriptSerializer().Serialize(reply);
            };
            var flag = Path.Combine(root, "enabled.json");
            var enable = new GridHostRequest { Action = "enabled", Value = "true" };
            var pause = new GridHostRequest { Action = "enabled", Value = "false" };
            send(new GridHostRequest { Action = "read" }, false);
            Require(!app.Active && !File.Exists(flag), "打开设置不应替旧用户决定格子开关");
            send(enable, false);
            send(new GridHostRequest { Action = "command", Key = "toggle-visibility" }, false);
            Require(app.Active && app.QuickHidden && File.ReadAllText(flag) == "true" && GridActivation.Saved(root),
                "临时隐藏改变了下次启动的选择");
            using (File.Open(flag, FileMode.Open, FileAccess.Read, FileShare.Read))
                send(pause, true);
            Require(app.Active && GridActivation.Saved(root), "保存暂停失败时仍改变了开关");
            send(pause, false);
            Require(!app.Active && File.ReadAllText(flag) == "false", "主动暂停未记住关闭选择");
            send(enable, false);
            app.Stop(false);
            Require(!app.Active && GridActivation.Saved(root), "运行中断覆盖了主动启用选择");
            send(pause, false);
            Require(!GridActivation.Saved(root), "运行中断后无法取消下次恢复");
            var create = new GridHostRequest { Id = GridState.NewId(), Action = "command", Key = "new", Value = "工作" };
            LocalJson.Write(Path.Combine(root, "request.json"), create);
            var replyPath = Path.Combine(root, "reply.json");
            using (File.Open(replyPath, FileMode.Open, FileAccess.Read, FileShare.Read))
                host.HandleRequest(null);
            host.HandleRequest(null);
            Require((string)LocalJson.Read<Dictionary<string, object>>(replyPath)["Id"] == create.Id &&
                app.Store.State.Boxes.Count == 1, "主设置重发确认时重复创建格子或未收到回复");
            send(new GridHostRequest { Action = "command", Key = "new", Value = "资料" }, false);
            var first = app.Store.State.Boxes[0];
            var second = app.Store.State.Boxes[1];
            string tab = first.Current().Id;
            host.Focus("grid-general", "pick", tab);
            var read = new GridHostRequest { Action = "read", Value = "grid-general" };
            Require(send(read, false).Contains("启动.lnk") && !send(read, false).Contains("启动.lnk"),
                "菜单定位未生效或状态轮询返回了文件清单");
            var pick = new GridHostRequest { Action = "command", Key = "pick", Box = first.Id, Tab = tab,
                Selection = new[] { new GridFileChoice { Path = shortcut } } };
            send(pick, false);
            send(pick, true);
            send(new GridHostRequest { Action = "box", Key = "rules", Box = first.Id, Tab = tab, Value = "*.txt" }, false);
            Require(send(new GridHostRequest { Action = "read", Key = "organize" }, false).Contains("清单.txt"),
                "归类预览没有返回匹配项目");
            var organize = new GridHostRequest { Action = "command", Key = "organize",
                Selection = new[] { new GridFileChoice { Path = document, Tab = second.Current().Id } } };
            send(organize, true);
            organize.Selection[0].Tab = tab;
            send(organize, false);
            send(new GridHostRequest { Action = "command", Key = "preview-move" }, true);
            send(new GridHostRequest { Action = "command", Key = "manager" }, true);
            send(new GridHostRequest { Action = "box", Key = "color", Box = first.Id, Tab = tab, Value = "#5a9bff" }, false);
            Require(new GridStore(root).State.Boxes[0].Color == "#5A9BFF" &&
                app.Store.State.Boxes[0].Current().Items.SequenceEqual(new[] { shortcut, document }),
                "单格颜色或原地分组未持久化");
            pick.Key = "release";
            pick.Selection[0].Tab = tab;
            send(pick, false);
            Require(app.Store.State.Boxes[0].Current().Items.Single() == document, "移出引用影响了其他项目");
            host.Focus("grid-general", "pick", tab);
            send(new GridHostRequest { Action = "box", Key = "move-tab", Box = first.Id, Tab = tab, Value = second.Id }, false);
            Require(app.Store.State.Boxes.Single().Active == tab, "合组没有激活移入的标签");
            Require(send(read, false).Contains("启动.lnk"), "打开设置期间合组后没有定位到原标签");
            send(new GridHostRequest { Action = "box", Key = "reorder-tab", Box = second.Id, Tab = tab,
                Value = second.Current().Id }, false);
            Require(app.Store.State.Boxes.Single().Tabs[0].Id == tab, "主设置没有保存标签顺序");
            var groupAction = new GridHostRequest { Action = "box", Key = "remove-box", Box = second.Id,
                Tab = tab, Value = tab };
            send(groupAction, true);
            Require(app.Store.State.Boxes.Single().Tabs.Count == 2, "过期的单格确认删除了新合入的标签");
            groupAction.Value = tab + "," + second.Active;
            groupAction.Key = "dissolve";
            send(groupAction, false);
            Require(app.Store.State.Boxes.Count == 2 && app.Store.State.Boxes[0].Id == second.Id &&
                app.Store.State.Boxes[0].Current().Items.Single() == document &&
                app.Store.State.Boxes[0].Current().Rules == "*.txt", "设置解散分组后未保留原规则和文件");
            send(new GridHostRequest { Action = "command", Key = "undo" }, false);
            groupAction.Key = "remove-box";
            send(groupAction, false);
            Require(!new GridStore(root).State.Boxes.Any() && Fingerprint(document, shortcut) == original,
                "设置删除整组后仍有引用或改变了原件");
            send(new GridHostRequest { Action = "command", Key = "undo" }, false);
            send(new GridHostRequest { Action = "box", Key = "move-tab", Box = second.Id, Tab = tab }, false);
            var split = app.Store.State.Boxes.Last();
            Require(split.Id != second.Id && split.Current().Items.Single() == document, "拆出标签丢失项目");
            host.Focus("grid-general", "pick", tab);
            send(new GridHostRequest { Action = "box", Key = "remove-box", Box = split.Id, Tab = tab, Value = tab }, false);
            Require(!send(read, false).Contains("启动.lnk"), "设置仍为已删除的格子加载文件");
            send(new GridHostRequest { Action = "command", Key = "undo" }, false);
            Require(!send(read, false).Contains("启动.lnk"), "撤销删除后重新触发了过期菜单操作");
            Require(app.Store.State.Boxes.Last().Current().Items.Single() == document, "删除格子后无法撤销");
            send(new GridHostRequest { Action = "stack", Key = "save", Rule = new GridStackRule { Name = "文档",
                Extensions = new List<string> { ".TXT", "pdf", "txt" } } }, false);
            Require(app.Store.State.StackRules.Single().Extensions.SequenceEqual(new[] { "txt", "pdf" }), "自定义叠放规则错误");
            send(new GridHostRequest { Action = "command", Key = "search-grid" }, false);
            send(new GridHostRequest { Action = "command", Key = "search-grid" }, true);
            var search = new GridStore(root).State.Boxes.Last();
            Require(search.Current().Search && !search.Current().AcceptsReferences, "搜索格子没有独立保存");
            send(new GridHostRequest { Action = "read", Key = "pick", Box = search.Id, Tab = search.Active }, true);
            send(new GridHostRequest { Action = "box", Key = "rules", Box = search.Id, Tab = search.Active, Value = "*.lnk" }, true);
            send(new GridHostRequest { Action = "box", Key = "sort", Box = search.Id, Tab = search.Active, Value = "name" }, true);
            var classify = new GridHostRequest { Action = "read", Key = "organize", Value = "categories" };
            Require(send(classify, false).Contains("@快捷方式"), "未配置规则时缺少按类型整理预览");
            classify.Action = "command";
            classify.Selection = new[] { new GridFileChoice { Path = shortcut, Tab = "@文档" } };
            send(classify, true);
            classify.Selection[0].Tab = search.Active;
            send(classify, true);
            classify.Selection[0].Tab = "@快捷方式";
            send(new GridHostRequest { Action = "local", Key = "skip-patterns", Value = "*.tmp；启动.*" }, false);
            send(classify, true);
            send(new GridHostRequest { Action = "local", Key = "skip-patterns", Value = "" }, false);
            send(classify, false);
            Require(app.Store.State.Boxes.Last().Current().Name == "快捷方式" && !app.Store.State.AutoSort &&
                app.Store.State.Boxes.Last().Current().Items.Single() == shortcut, "分类未能原地建立格子或启用了自动整理");
            send(new GridHostRequest { Action = "command", Key = "undo" }, false);
            classify.Selection[0].Tab = tab;
            send(classify, false);
            Require(app.Store.State.Tabs().Single(member => member.Id == tab).Items.Contains(shortcut), "按类别分配已有格子失败");
            send(new GridHostRequest { Action = "local", Key = "visibility-shortcut", Value = "F7" }, false);
            send(new GridHostRequest { Action = "local", Key = "search-shortcut", Value = "F7" }, true);
            send(new GridHostRequest { Action = "command", Key = "toggle-visibility" }, true);
            app.SavePins(new[] { document, document, shortcut });
            Require(app.PinnedResults().Length == 2 && GridLocalOptions.Load(root).VisibilityShortcut == "F7",
                "本机快捷键与收藏未正确保存");
            var chooseLocal = new GridHostRequest { Action = "command", Key = "pick-local", Tab = tab, Box = split.Id };
            string extra = Path.Combine(fixtures, "子目录", "本机快捷方式.lnk");
            Directory.CreateDirectory(Path.GetDirectoryName(extra));
            File.WriteAllText(extra, "fixture-link");
            string hidden = Path.Combine(fixtures, "隐藏.txt");
            File.WriteAllText(hidden, "hidden");
            File.SetAttributes(hidden, FileAttributes.Hidden);
            bool hiddenRejected = false;
            try { host.AddPickedFiles(chooseLocal, new[] { extra, hidden }); }
            catch (InvalidOperationException error) { hiddenRejected = error.Message == References.Unavailable; }
            Require(hiddenRejected && !app.Store.State.Tabs().Any(t => t.Items.Contains(extra) || t.Items.Contains(hidden)),
                "本机选择器错误添加了隐藏文件或同批其他项目");
            host.AddPickedFiles(chooseLocal, new[] { document, extra });
            Require(new GridStore(root).State.Tabs().Single(item => item.Id == tab).Items.Last() == extra &&
                File.ReadAllText(extra) == "fixture-link", "本机选择未保留原始路径和快捷方式本身");
            bool rejectedLocal = false;
            try { host.AddPickedFiles(chooseLocal, new[] { Path.Combine(root, "layout.json") }); }
            catch (InvalidOperationException) { rejectedLocal = true; }
            Require(rejectedLocal, "隔离选择器接受了工作样本外的文件");
            send(new GridHostRequest { Action = "setting", Key = "capsule-bar", Value = "Vertical" }, false);
            var eligible = app.CapsuleGroups(app.DisplayPlan(app.DisplayChoices())).First(group => group.Length > 1);
            send(new GridHostRequest { Action = "command", Key = "capsule-order", Box = eligible[0], Value = eligible[1] }, false);
            Require(app.Store.State.CapsuleOrder.First() == eligible[1], "主设置胶囊调序未生效");
            send(new GridHostRequest { Action = "command", Key = "capsule-reset-order" }, false);
            Require(app.Store.State.CapsuleOrder.Count == 0, "没有恢复按位置排列胶囊");
            app.Store.Export(Path.Combine(root, "portable.json"));
            Require(!File.ReadAllText(Path.Combine(root, "portable.json")).Contains("VisibilityShortcut"),
                "本机快捷键被写入布局备份");
            Require(original == Fingerprint(document, shortcut) && !Directory.Exists(Path.Combine(root, "organized")) &&
                !File.Exists(Path.Combine(root, "organization-history.json")), "原地分组产生了搬移或改写文件");
            app.ShowManager();
            Require(!Application.OpenForms.OfType<GridManager>().Any(window => window.Visible), "主设置唤起了旧管理面板");
            app.Stop(true);
        }
        var restart = Directory.CreateDirectory(Path.Combine(root, "restart")).FullName;
        using (var firstRun = new GridApplication(restart, true, null, hostRequests: restart))
        {
            firstRun.SetEnabled(true);
            firstRun.Stop(true);
        }
        using (var nextRun = new GridApplication(restart, true, null, hostRequests: restart))
        {
            Require(GridActivation.ShouldResume(restart, isolated: false, canEnable: true),
                "正常退出后再次启动未恢复启用选择");
            Require(!GridActivation.ShouldResume(restart, isolated: false, canEnable: false),
                "缺少运行文件或布局损坏时仍尝试恢复");
            nextRun.ResumeIfEnabled();
            nextRun.ResumeIfEnabled(afterSleep: true);
            Require(!nextRun.Active, "隔离运行不应自动接管桌面");
            nextRun.SetEnabled(false);
            nextRun.Stop(true);
        }
        Require(!GridActivation.ShouldResume(restart, isolated: false, canEnable: true),
            "暂停退出后格子又被启用");
        foreach (string invalid in new[] { "1", "\"true\"", "true!", "truefalse", "true ", "True" })
        {
            File.WriteAllText(Path.Combine(restart, "enabled.json"), invalid);
            Require(!GridActivation.ShouldResume(restart, isolated: false, canEnable: true),
                "错误格式的开关被当成启用");
        }
    }

    private static void VerifyOrganization(string root)
    {
        string desktop = Path.Combine(root, "desktop");
        Directory.CreateDirectory(desktop);
        string file = Path.Combine(desktop, "同盘测试.txt");
        // 模拟旧版本已经搬移完成的历史，当前引擎只允许撤回。
        var org = new GridOrganization(root);
        string archive = Directory.CreateDirectory(Path.Combine(root, "organized")).FullName;
        var record = new OrganizedItem { Id = GridState.NewId(), Source = file, Status = "moved",
            Destination = Path.Combine(archive, "同盘测试.txt") };
        File.WriteAllText(record.Destination, "original");
        record.Fingerprint = GridOrganization.Fingerprint(record.Destination, false);
        var attributes = File.GetAttributes(record.Destination);
        var history = Path.Combine(root, "organization-history.json");
        LocalJson.Write(history, new[] { record });
        File.WriteAllText(file, "collision");
        bool blocked = false;
        try { org.Restore(record.Id); }
        catch (InvalidOperationException) { blocked = true; }
        Require(blocked && File.ReadAllText(file) == "collision" && File.ReadAllText(record.Destination) == "original",
            "冲突时恢复操作覆盖了文件");
        File.Delete(file);
        var restored = org.Restore(record.Id);
        Require(restored.Status == "restored" && GridOrganization.Fingerprint(file, false) == record.Fingerprint &&
            File.GetAttributes(file) == attributes && !File.Exists(restored.Destination),
            "恢复未保留原内容或留下副本");

        string folder = Path.Combine(desktop, "文件夹");
        var interrupted = new OrganizedItem { Id = GridState.NewId(), Source = folder, Directory = true,
            Status = "moving", Destination = Path.Combine(archive, "文件夹") };
        Directory.CreateDirectory(interrupted.Destination);
        File.WriteAllText(Path.Combine(interrupted.Destination, "子文件.txt"), "folder file");
        interrupted.Fingerprint = GridOrganization.Fingerprint(interrupted.Destination, true);
        LocalJson.Write(history, new[] { restored, interrupted });
        org.Recover();
        Require(org.Read().Single(item => item.Id == interrupted.Id).Status == "moved", "重启未核对未完成的搬移");
        Require(org.Restore(interrupted.Id).Status == "restored" && File.ReadAllText(Path.Combine(folder, "子文件.txt")) == "folder file",
            "旧版文件夹未能恢复");
    }

    private static ShellIcons.IconPosition IconAt(string id, int x)
    {
        return new ShellIcons.IconPosition { Id = id, Label = "同名", Anchor = new Point(x + 12, 4), Center = new Point(x + 28, 20) };
    }

    private static void VerifyShellIdentity(string root)
    {
        var user = Directory.CreateDirectory(Path.Combine(root, "个人")).FullName;
        var shared = Directory.CreateDirectory(Path.Combine(root, "公共")).FullName;
        string first = Path.Combine(user, "同名.txt"), second = Path.Combine(shared, "同名.txt");
        File.WriteAllText(first, "个人样本");
        File.WriteAllText(second, "公共样本");
        var known = new[] { DesktopItem.FromPath(first), DesktopItem.FromPath(second) }.ToDictionary(
            x => x.Id, StringComparer.OrdinalIgnoreCase);
        known[second].Shared = true;
        var left = IconAt(first, -96); var right = IconAt(second, 0);
        var start = new[] { left, right }; var end = new[] { right, left };
        var a = new DesktopItem { Name = "同名", NativeBounds = new Rectangle(-96, 7, 72, 68) };
        var b = new DesktopItem { Name = "同名", NativeBounds = new Rectangle(0, 7, 72, 68) };
        var bounds = new[] { b, a };
        var result = ShellIcons.Bind(start, bounds, end, known);
        if (result.Count != 2 || result[0].Id != first || result[0].NativeBounds != a.NativeBounds || result[0].Shared ||
            result[1].Id != second || result[1].NativeBounds != b.NativeBounds || !result[1].Shared)
            throw new Exception("同名项目未独立绑定。");

        ExpectIconRefusal(() => ShellIcons.Bind(start, bounds.Take(1).ToArray(), end, known));
        ExpectIconRefusal(() => ShellIcons.Bind(start, bounds, new[] { left, left }, known));
        ExpectIconRefusal(() => ShellIcons.Bind(new[] { left, left }, bounds, end, known));
        ExpectIconRefusal(() => ShellIcons.Bind(start, bounds, new[] { IconAt(first, 0), IconAt(second, -96) }, known));
        var unknown = IconAt(Path.Combine(root, "其他.txt"), -96);
        var ordinary = new GridTab { Items = new List<string> { first, Path.Combine(root, "本机其他文件.txt") } };
        var search = new GridTab { Search = true };
        var mapping = new GridTab { Folder = shared };
        var folders = new[] { user, shared };
        var excluded = DesktopFolderView.Exclusions(new[] { ordinary, mapping, search }, folders);
        Require(excluded.SetEquals(new[] { first }) && !excluded.Contains(second), "筛选混淆同名文件或排除了映射目录");
        Require(DesktopFolderView.Exclusions(new[] { ordinary }, folders, new[] { known[second] }).Count == 0 &&
            ordinary.Items.Contains(first), "不可见项目仍从桌面排除或从布局中删除");
        Require(!References.Displayable(Path.Combine(user, "Desktop.ini"), FileAttributes.Normal) &&
            !References.Displayable(first, FileAttributes.Directory | FileAttributes.Hidden) &&
            References.Displayable(first, FileAttributes.ReadOnly), "可见性校验不匹配界面规则");
        Require(DesktopFolderView.Exclusions(new[] { mapping, search }, folders).Count == 0,
            "未引用桌面项目时仍创建了替代视图");
        var recovery = new Recovery(root);
        var lease = new GridLease { Token = GridState.NewId() };
        Require(recovery.MustRestore(lease), "旧版交接无法恢复");
        lease.SystemView = true;
        Require(!recovery.MustRestore(lease), "用户关闭的原始桌面会被错误打开");
        recovery.Signal("filtered", lease.Token);
        Require(recovery.MustRestore(lease), "启用筛选后失去恢复保护");
        recovery.Signal("filtered", GridState.NewId());
        Require(!recovery.MustRestore(lease), "恢复信号串到另一会话");
        Require(!ShellIcons.HasPosition(new Point(int.MaxValue, int.MaxValue)) &&
            ShellIcons.HasPosition(new Point(-1024, -60)), "Shell 临时位置与负坐标显示器没有正确区分");
        ExpectIconRefusal(() => ShellIcons.Bind(new[] { unknown, right }, bounds, new[] { unknown, right }, known));
        var overlap = new DesktopItem { Name = "同名", NativeBounds = Rectangle.Union(a.NativeBounds, b.NativeBounds) };
        ExpectIconRefusal(() => ShellIcons.Bind(start, new[] { a, overlap }, end, known));
        ExpectIconRefusal(() => ShellIcons.Bind(start, new[] { a, a }, end, known));
        var different = new DesktopItem { Name = "已变化", NativeBounds = b.NativeBounds };
        ExpectIconRefusal(() => ShellIcons.Bind(start, new[] { a, different }, end, known));
        var unmapped = IconAt(second, 300);
        ExpectIconRefusal(() => ShellIcons.Bind(new[] { left, unmapped }, bounds, new[] { left, unmapped }, known));
        if (File.ReadAllText(first) != "个人样本" || File.ReadAllText(second) != "公共样本")
            throw new Exception("同名文件内容变化。");
    }

    private static void ExpectIconRefusal(Action action)
    {
        try { action(); }
        catch (InvalidOperationException) { return; }
        throw new Exception("不一致的桌面快照被误接受。");
    }

    [ComImport, Guid("000214e4-0000-0000-c000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IShellContextMenu
    {
        [PreserveSig] int QueryContextMenu(IntPtr menu, uint index, uint first, uint last, uint flags);
        void InvokeCommand();
        [PreserveSig] int GetCommandString(UIntPtr id, uint type, IntPtr reserved,
            [MarshalAs(UnmanagedType.LPWStr)] StringBuilder text, uint count);
    }
    [DllImport("user32.dll")] private static extern IntPtr CreatePopupMenu();
    [DllImport("user32.dll")] private static extern bool DestroyMenu(IntPtr menu);

    // 获取系统菜单的规范动词，不执行删除等文件操作。
    private static HashSet<string> ShellVerbs(ShellIcons.IShellView view, uint selection)
    {
        var iid = typeof(IShellContextMenu).GUID;
        IntPtr ptr;
        view.GetItemObject(selection, ref iid, out ptr);
        var menu = CreatePopupMenu();
        var verbs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var context = (IShellContextMenu)Marshal.GetObjectForIUnknown(ptr);
        try
        {
            int count = context.QueryContextMenu(menu, 0, 1, 0x7fff, 0x10);
            Require(count > 0, "系统右键菜单不可用");
            for (int i = 0; i < (count & 0xffff); i++)
            {
                var buffer = new StringBuilder(200);
                if (context.GetCommandString(new UIntPtr((uint)i), 4, IntPtr.Zero, buffer, 200) == 0 && buffer.Length > 0)
                    verbs.Add(buffer.ToString());
            }
        }
        finally
        {
            DestroyMenu(menu);
            Marshal.ReleaseComObject(context);
            Marshal.Release(ptr);
        }
        return verbs;
    }

    [ComImport, Guid("000214F9-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IShellLinkW
    {
        void GetPath(); void GetIDList(); void SetIDList(); void GetDescription(); void SetDescription();
        void GetWorkingDirectory(); void SetWorkingDirectory(); void GetArguments(); void SetArguments();
        void GetHotkey(); void SetHotkey(); void GetShowCmd(); void SetShowCmd(); void GetIconLocation();
        void SetIconLocation(); void SetRelativePath(); void Resolve();
        void SetPath([MarshalAs(UnmanagedType.LPWStr)] string path);
    }

    [DllImport("user32.dll", EntryPoint = "SendMessageW")]
    private static extern IntPtr SendListMessage(IntPtr window, uint message, IntPtr param, IntPtr data);

    private static void SetFolderBackground(DesktopFolderView surface, Color color)
    {
        var sample = new Bitmap(880, 600);
        using (var canvas = Graphics.FromImage(sample))
        {
            canvas.Clear(color);
            canvas.FillRectangle(Brushes.SeaGreen, 750, 0, 130, 600);
        }
        surface.SetWallpaper(sample);
    }

    // 只让隔离列表画到内存，检查壁纸区域和图标内容，不读取或保存用户屏幕。
    private static void VerifyFolderBackground(DesktopFolderView surface)
    {
        IntPtr shell;
        surface.View.GetWindow(out shell);
        var list = Native.FindWindowEx(shell, IntPtr.Zero, "SysListView32", null);
        Require(list != IntPtr.Zero, "缺少隔离文件列表");
        using (var bitmap = new Bitmap(880, 600))
        {
            // Shell 刷新期间可能暂停绘制。仅在两个采样点都保留测试底色时等待。
            Wait(() =>
            {
                Application.DoEvents();
                using (var graphics = Graphics.FromImage(bitmap))
                {
                    graphics.Clear(Color.Magenta);
                    var dc = graphics.GetHdc();
                    try { SendListMessage(list, 0x0318, dc, new IntPtr(0xC)); }
                    finally { graphics.ReleaseHdc(dc); }
                }
                return bitmap.GetPixel(650, 420).ToArgb() != Color.Magenta.ToArgb() ||
                    bitmap.GetPixel(800, 120).ToArgb() != Color.Magenta.ToArgb();
            }, 7000, "系统列表未恢复绘制");
            int expected = surface.BackColor.ToArgb();
            Require(bitmap.GetPixel(650, 420).ToArgb() == expected && bitmap.GetPixel(800, 120).ToArgb() == Color.SeaGreen.ToArgb(),
                "系统列表用自己的底色覆盖了桌面背景");
            var layout = ShellIcons.Layout.Capture(surface.Items);
            foreach (var point in layout.Positions.Values)
            {
                var area = Rectangle.Intersect(new Rectangle(point, new Size(layout.Size, layout.Size)),
                    new Rectangle(Point.Empty, bitmap.Size));
                bool drawn = false;
                for (int y = area.Top; !drawn && y < area.Bottom; y += 2)
                    for (int x = area.Left; !drawn && x < area.Right; x += 2)
                        drawn = bitmap.GetPixel(x, y).ToArgb() != expected;
                Require(drawn, "格外图标没有画在桌面背景上");
            }
        }
    }

    private sealed class WallpaperMonitors : DesktopWallpaper.IDesktopWallpaper
    {
        internal string[] Devices;
        public void GetMonitorDevicePathCount(out uint count) { count = (uint)Devices.Length; }
        public void GetMonitorDevicePathAt(uint index, out string id) { id = Devices[index]; }
        public int GetMonitorRECT(string id, out DesktopWallpaper.MonitorArea area)
        {
            // 失败时故意返回看似有效的副屏坐标，检查调用方是否先判断 HRESULT。
            area = id == "main" ? new DesktopWallpaper.MonitorArea { Right = 2560, Bottom = 1600 } :
                new DesktopWallpaper.MonitorArea { Left = -1920, Bottom = 1080 };
            if (id == "detached") return 1;
            if (id == "failed") return unchecked((int)0x80004005);
            return 0;
        }
        public void SetWallpaper() { throw new NotSupportedException(); }
        public void GetWallpaper(string id, out string path) { throw new NotSupportedException(); }
        public void SetBackgroundColor() { throw new NotSupportedException(); }
        public void GetBackgroundColor(out int color) { throw new NotSupportedException(); }
        public void SetPosition() { throw new NotSupportedException(); }
        public void GetPosition(out DesktopWallpaper.Position position) { throw new NotSupportedException(); }
    }

    private static void VerifyWallpaperMonitors()
    {
        var screens = new[] { new Rectangle(0, 0, 2560, 1600), new Rectangle(-1920, 0, 1920, 1080) };
        var desktop = new WallpaperMonitors { Devices = new[] { "failed", "main", "detached", "left" } };
        var active = DesktopWallpaper.ActiveMonitors(desktop, screens);
        Require(active.Count == 2 && active[screens[0]] == "main" && active[screens[1]] == "left",
            "多余的壁纸记录阻断或替换了在用屏幕");
        desktop.Devices = new[] { "main", "failed", "main" };
        bool refused = false;
        try { DesktopWallpaper.ActiveMonitors(desktop, screens); }
        catch (InvalidOperationException) { refused = true; }
        Require(refused, "在用屏幕缺失时仍允许切换桌面背景");
    }

    private static void VerifyNativeFolder(string root)
    {
        using (var wallpaper = new Bitmap(16, 8))
        using (var source = Graphics.FromImage(wallpaper))
        using (var desktop = new Bitmap(100, 64))
        using (var canvas = Graphics.FromImage(desktop))
        {
            source.Clear(Color.CornflowerBlue);
            foreach (DesktopWallpaper.Position position in Enum.GetValues(typeof(DesktopWallpaper.Position)))
            {
                canvas.Clear(Color.Maroon);
                DesktopWallpaper.Draw(canvas, new Rectangle(24, 0, 64, 64), wallpaper, position);
                bool border = position == DesktopWallpaper.Position.Center || position == DesktopWallpaper.Position.Fit;
                Require(desktop.GetPixel(12, 32).ToArgb() == Color.Maroon.ToArgb() &&
                    desktop.GetPixel(56, 32).B > 200 && (desktop.GetPixel(56, 4).B < 5) == border &&
                    (desktop.GetPixel(28, 32).B < 5) == (position == DesktopWallpaper.Position.Center),
                    "壁纸选项或分屏裁剪不符 · " + position);
            }
        }
        Directory.CreateDirectory(root);
        string document = Path.Combine(root, "同名.txt");
        string shortcut = Path.Combine(root, "同名.lnk");
        string other = Path.Combine(root, "保留.txt");
        File.WriteAllText(document, "document");
        File.WriteAllText(other, "untouched");
        CreateSampleShortcut(document, shortcut);
        string initial = Fingerprint(document, other, shortcut);
        Func<string, HashSet<string>> exclude = file => new HashSet<string>(new[] { file }, StringComparer.OrdinalIgnoreCase);
        using (var surface = new DesktopFolderView())
        {
            surface.BackColor = Color.FromArgb(29, 73, 121);
            SetFolderBackground(surface, surface.BackColor);
            // 首次 Shell 枚举已开始，但控制器尚未取得 View 时又有项目入格。
            surface.PrepareFixture(root, exclude(shortcut));
            var firstPass = Stopwatch.StartNew();
            while (firstPass.ElapsedMilliseconds < 360)
            {
                Application.DoEvents();
                Thread.Sleep(15);
            }
            surface.ChangeFilter(exclude(document));
            Action<int> ready = count => Wait(() =>
            {
                Application.DoEvents();
                if (!surface.Ready()) return false;
                int actual;
                surface.Items.ItemCount(2, out actual);
                return actual == count;
            }, 7800, "系统文件视图没有按预期显示项目");
            ready(2);
            VerifyFolderBackground(surface);
            var items = surface.Items;
            var view = surface.View;
            var before = ShellIcons.Layout.Capture(items);
            Require(ShellIcons.Members(items).SetEquals(new[] { shortcut, other }),
                "独立核对格外名单时没有按完整路径区分文档和快捷方式");
            // 让运行时把 HRESULT 转为实际异常类型。排列接口失败不能阻止核对真实文件列表。
            foreach (int failure in new[] { unchecked((int)0x80004001), unchecked((int)0x80070005),
                unchecked((int)0x80070057), unchecked((int)0x80004005) })
            {
                Require(!DesktopFolderView.TryArrangement(() => Marshal.ThrowExceptionForHR(failure)) &&
                    ShellIcons.Members(items).SetEquals(before.Positions.Keys), "排列不可用时无法核对格外图标");
            }
            Require(before.Positions.ContainsKey(shortcut) && before.Positions.ContainsKey(other) &&
                !before.Positions.ContainsKey(document), "过滤误伤同名快捷方式或保留了已入格文档");
            items.SetCurrentFolderFlags(1, 0);
            uint flags;
            items.GetCurrentFolderFlags(out flags);
            Require((flags & 1) == 0, "系统手动排列不可用");
            items.SetCurrentFolderFlags(1, 1);
            items.GetCurrentFolderFlags(out flags);
            Require((flags & 1) == 1, "系统自动排列不可用");
            var delivered = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            for (int i = 0; i < 2; i++)
            {
                items.SelectItem(i, 1 | 4 | 16);
                var verbs = ShellVerbs(view, 1);
                Require(verbs.Contains("delete") && verbs.Contains("properties") && verbs.Contains("copy"),
                    "系统文件菜单缺少删除、属性或复制 · " + string.Join(", ", verbs));
                // 读取该选择真正提供的拖放数据，不接触系统剪贴板。
                var iid = typeof(System.Runtime.InteropServices.ComTypes.IDataObject).GUID;
                IntPtr ptr;
                view.GetItemObject(1, ref iid, out ptr);
                var data = Marshal.GetObjectForIUnknown(ptr);
                try
                {
                    var drop = new DataObject(data);
                    var paths = drop.GetFileDropList();
                    Require(paths.Count == 1, "Shell 选择未提供原始文件路径");
                    delivered.Add(paths[0]);
                }
                finally { Marshal.ReleaseComObject(data); Marshal.Release(ptr); }
            }
            Require(delivered.SetEquals(new[] { shortcut, other }), "Shell 拖放把快捷方式改成了目标文件");
            surface.BackColor = Color.FromArgb(106, 57, 43);
            SetFolderBackground(surface, surface.BackColor);
            surface.ChangeFilter(exclude(shortcut));
            ready(2);
            VerifyFolderBackground(surface);
            var changed = ShellIcons.Layout.Capture(items);
            Require(surface.View == view && changed.Positions.ContainsKey(document) && !changed.Positions.ContainsKey(shortcut),
                "切换成员重建了视图或快捷方式被解析为目标文件");
            items.SetCurrentFolderFlags(5, 0);
            var movable = ShellIcons.Layout.Capture(items);
            movable.Positions[document] = new Point(420, 220);
            movable.Apply(items);
            Wait(() =>
            {
                Application.DoEvents();
                return ShellIcons.Layout.Capture(items).Positions[document] == movable.Positions[document];
            }, 3000, "手动排列未保留指定位置");
            view.Refresh();
            string added = Path.Combine(root, "刷新后新增.txt");
            File.WriteAllText(added, "new");
            ready(3);
            VerifyFolderBackground(surface);
            var refreshed = ShellIcons.Layout.Capture(items);
            Require(!refreshed.Positions.ContainsKey(shortcut) && refreshed.Positions.ContainsKey(added), "系统刷新后丢失过滤或未显示新增文件");
            Require(surface.RecheckFilter() == null && !surface.Loading, "没有重复图标时不应重刷列表");
            // 模拟系统更新后同路径项目已在列表中，而排除名单没有再发生变化。
            surface.Excluded.Add(added);
            var retained = surface.RecheckFilter();
            Require(retained != null && retained.SetEquals(new[] { shortcut }), "修复重复显示时影响了其他已入格的项目");
            ready(2);
            var repaired = ShellIcons.Layout.Capture(items);
            Require(!repaired.Positions.ContainsKey(added) && !repaired.Positions.ContainsKey(shortcut) &&
                repaired.Positions.ContainsKey(other) && repaired.Positions.ContainsKey(document) &&
                surface.View == view, "重新筛选影响了格外项目或重建了系统视图");
            // 使用同一个快捷方式的副本模拟软件在原位置重新安装。只替换隔离目录内的测试样本。
            string replacement = Path.Combine(root, "更新中的快捷方式.lnk");
            File.Copy(shortcut, replacement);
            File.Replace(replacement, shortcut, null);
            view.Refresh();
            ready(2);
            Require(!ShellIcons.Layout.Capture(items).Positions.ContainsKey(shortcut) &&
                surface.RecheckFilter() == null, "更新后相同路径的快捷方式仍同时出现在桌面");
            surface.ChangeFilter(new HashSet<string>());
            ready(4);
            Require(ShellIcons.Layout.Capture(items).Positions.ContainsKey(shortcut), "释放后未恢复原始快捷方式");
            // 模拟放下第二个图标时，Shell 在首次核对前返回了上一轮的枚举结果。
            surface.ChangeFilter(exclude(document));
            Wait(() =>
            {
                Application.DoEvents();
                int count;
                items.ItemCount(2, out count);
                return count == 3;
            }, 5000, "未取得交接中的文件列表");
            surface.Excluded.Add(shortcut);
            ready(2);
            var settled = ShellIcons.Layout.Capture(items).Positions;
            Require(surface.View == view && settled.Count == 2 && settled.ContainsKey(other) && settled.ContainsKey(added),
                "松手后旧枚举结果阻塞了交接或误筛了格外项目");
            surface.ChangeFilter(new HashSet<string> { document, shortcut, other, added });
            ready(0);
            VerifyFolderBackground(surface);
        }
        using (var dual = new DesktopFolderView())
        {
            // 主屏位于右下方，副屏在左侧且更高。工作区排除任务栏，窗口仍覆盖整个虚拟桌面。
            dual.PrepareFixture(root, exclude(shortcut));
            dual.ConfigureWorkAreas(new Rectangle(-440, -60, 880, 600), new[] {
                new Rectangle(0, 0, 440, 500), new Rectangle(-440, -60, 440, 560)
            });
            var primary = new Rectangle(440, 60, 440, 500);
            Action checkPrimary = () => Wait(() =>
            {
                Application.DoEvents();
                if (!dual.Ready()) return false;
                var layout = ShellIcons.Layout.Capture(dual.Items);
                return (layout.Flags & 1) != 0 && layout.Positions.Count == 3 &&
                    layout.Positions.Values.All(point => primary.Contains(point));
            }, 7800, "自动排列的格外图标未从主屏工作区开始");
            checkPrimary();
            dual.ChangeFilter(exclude(document));
            checkPrimary();
            dual.Items.SetCurrentFolderFlags(5, 0);
            var manual = ShellIcons.Layout.Capture(dual.Items);
            manual.Positions[other] = new Point(120, 180);
            manual.Apply(dual.Items);
            Wait(() =>
            {
                Application.DoEvents();
                var positions = ShellIcons.Layout.Capture(dual.Items).Positions;
                return positions[other] == manual.Positions[other] && primary.Contains(positions[shortcut]);
            }, 3000, "手动排列时未保留分屏位置");
        }
        Require(initial == Fingerprint(document, other, shortcut), "系统筛选改变了原始文件或属性");
    }

    private static void CreateSampleShortcut(string document, string shortcut)
    {
        // 直接使用 Unicode 路径，避免脚本宿主按运行机的非 Unicode 代码页处理中文文件名。
        var link = (IShellLinkW)Activator.CreateInstance(Type.GetTypeFromCLSID(
            new Guid("00021401-0000-0000-C000-000000000046")));
        try
        {
            link.SetPath(document);
            ((System.Runtime.InteropServices.ComTypes.IPersistFile)link).Save(shortcut, true);
        }
        finally { Marshal.ReleaseComObject(link); }
    }

    private static void VerifyGridClock()
    {
        var clock = new GridClock();
        Require(!clock.Poll() && clock.ActiveMilliseconds > 0, "无法读取系统工作时间");
        clock = new GridClock();
        Require(!clock.Sample(20000, 10000) && !clock.Sample(24199, 14199) && !clock.TimedOut(10000),
            "已有休眠历史或正常心跳被当成唤醒或超时");
        Require(!clock.Sample(24200, 14200) && clock.TimedOut(10000), "常规卡死没有在 4.2 秒触发保护");
        Require(clock.Sample(3624300, 14300) && !clock.TimedOut(14200), "一小时休眠误计入守护超时");
        Require(!clock.Sample(3634299, 24299) && !clock.TimedOut(14200), "唤醒宽限不足或重复触发");
        Require(!clock.Sample(3634300, 24300) && clock.TimedOut(14200) && !clock.TimedOut(24299),
            "唤醒宽限结束后没有独立判断控制器和渲染器心跳");
    }

    // 仅在隐藏桌面向本测试窗口发送电源消息。禁用自动计时和实际接管，手动驱动心跳。
    private static void VerifyGridWake(string root, string renderer)
    {
        Directory.CreateDirectory(root);
        var flags = System.Reflection.BindingFlags.Instance | System.Reflection.BindingFlags.NonPublic;
        var type = typeof(GridApplication);
        using (var app = new GridApplication(root, false, null, rendererExecutable: renderer, hostRequests: root))
        {
            ((System.Windows.Forms.Timer)type.GetField("timer", flags).GetValue(app)).Stop();
            type.GetField("nextAttach", flags).SetValue(app, DateTime.MaxValue);
            var owner = (GridControlWindow)type.GetField("owner", flags).GetValue(app);
            Action wake = () =>
            {
                SendListMessage(owner.Handle, 0x218, new IntPtr(0x12), IntPtr.Zero);
                Require(owner.Resumed, "未接收自动唤醒通知");
                SendListMessage(owner.Handle, 0x218, new IntPtr(7), IntPtr.Zero);
                type.GetMethod("Tick", flags).Invoke(app, new object[] { null, EventArgs.Empty });
                Require(!owner.Resumed, "重复的唤醒通知未合并");
            };
            wake();
            Require(!app.Active, "没有保存启用选择时唤醒接管了桌面");
            GridActivation.Save(root, true);
            app.ResumeIfEnabled();
            type.GetField("enabled", flags).SetValue(app, true);
            app.ToggleVisibility();
            Require(!app.ShouldReconnect(true, DateTime.UtcNow) && app.ShouldReconnect(false, DateTime.UtcNow),
                "常规守护退出与 Explorer 重建的策略混淆");
            app.ResumeIfEnabled(afterSleep: true);
            Require(app.Phase == "attached" && app.QuickHidden && app.ShouldReconnect(true, DateTime.UtcNow) &&
                !app.ShouldReconnect(true, DateTime.UtcNow.AddSeconds(91)), "唤醒改写了显隐或没有限时重连");
            app.Stop(false);
            wake();
            Require(app.Phase == "attaching", "守护已退出时，迟到的唤醒通知未恢复启用选择");
            app.SetEnabled(false);
            wake();
            Require(!app.Active && !app.ShouldReconnect(true, DateTime.UtcNow) && !GridActivation.Saved(root),
                "主动暂停没有取消唤醒重连");
            app.Stop(true);
        }
    }

    private static void VerifyWinUISurface(string root, string renderer)
    {
        Native.DpiAware();
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        VerifyGridWake(Path.Combine(root, "wake"), renderer);
        string mapped = Path.Combine(root, "fixtures", "mapping");
        Directory.CreateDirectory(mapped);
        File.WriteAllText(Path.Combine(mapped, "mapped-grid-probe.txt"), "mapping probe");
        string left = Path.Combine(root, "fixtures", "left-stack.txt");
        string right = Path.Combine(root, "fixtures", "right-stack.txt");
        File.WriteAllText(left, "left stack");
        File.WriteAllText(right, "right stack");
        string dropFile = Path.Combine(root, "fixtures", "拖入样本.txt");
        string dropLink = Path.Combine(root, "fixtures", "拖入样本.lnk");
        File.WriteAllText(dropFile, "drop");
        CreateSampleShortcut(dropFile, dropLink);
        string dropOriginals = Fingerprint(dropFile, dropLink);
        File.WriteAllText(Path.Combine(root, "isolated-test-data.marker"), "SoulDesk isolated test data");
        File.WriteAllText(Path.Combine(root, "test-reference-menu.request"), "isolated menu");
        File.WriteAllText(Path.Combine(root, "test-reference-order.request"), "isolated order");
        var store = new GridStore(root);
        store.Change(state =>
        {
            var box = state.Add("隔离窗口", null);
            box.SetCollapseMode(GridBox.Expanded);
            state.Attach(box.Current().Id, new[] { left, right });
            box.Tabs.Add(new GridTab { Name = "拆分样本" });
            var json = new JavaScriptSerializer();
            string key = "Manual:" + GridState.NewId();
            box.Current().StackSettings["FileStackMemberOverrides"] = json.Serialize(
                new Dictionary<string, string[]> { { key, new[] { left, right } } });
            box.Current().StackSettings["FileStackNameOverrides"] = json.Serialize(
                new Dictionary<string, string> { { key, "stack-probe" } });
            var mappedBox = state.Add("目录映射", mapped);
            mappedBox.Current().FolderOpen = "Embedded";
            mappedBox.UseCustomOpacity = true;
            mappedBox.Opacity = 35;
            var searchBox = state.Add("搜索", null);
            searchBox.Current().Search = true;
            searchBox.SetCollapseMode(GridBox.Expanded);
            state.Add("拖入样本", null).SetCollapseMode(GridBox.Expanded);
            foreach (var mode in new[] { "图标拖排", "列表拖排" })
            {
                var order = state.Add(mode, null);
                order.SetCollapseMode(GridBox.Expanded);
                order.Current().List = mode == "列表拖排";
                order.Current().ChangeSort("name");
                string a = Path.Combine(root, "fixtures", mode + "A.txt");
                string b = Path.Combine(root, "fixtures", mode + "B.txt");
                File.WriteAllText(a, "first");
                File.WriteAllText(b, "last");
                state.Attach(order.Active, new[] { a, b });
            }
            GridPreferences.Set(state, "WidgetMaterialType", "Acrylic");
            GridPreferences.Set(state, "WidgetOpacity", "0.75");
            GridPreferences.Set(state, "WidgetMaterialIntensity", "0.55");
        });
        using (var app = new GridApplication(root, true, null, false, renderer))
        {
            try
            {
                string session = Directory.GetDirectories(root, "deskbox-renderer-*").Single();
                string error = Path.Combine(session, "preview-error.txt");
                string ready = Path.Combine(session, "preview-ready.json");
                Wait(() => { Application.DoEvents(); return File.Exists(ready); },
                    43000, "WinUI 格子没有完成首帧", () => File.Exists(error) ? File.ReadAllText(error) : "");
                string launch = File.ReadAllText(ready);
                Require(launch.Contains("mapped-grid-probe.txt"), "WinUI 未加载映射目录内容");
                Require(launch.Contains("stack-probe"), "WinUI 未加载自定义堆栈内容");
                var probe = new JavaScriptSerializer().Deserialize<Dictionary<string, object>>(launch);
                var menu = (Dictionary<string, object>)probe["menu"];
                var commands = ((System.Collections.IEnumerable)menu["labels"]).Cast<string>().ToArray();
                Require(commands.Contains("隐藏格子") && commands.Contains("删除整个格子") &&
                    commands.Contains("移除当前标签") && commands.Contains("解散分组"), "格子菜单缺少分组操作");
                Require(commands.Any(label => label.Contains("搜索文件和应用")) &&
                    commands.Any(label => label.Contains("搜索格子设置")) &&
                    !commands.Any(label => label.Contains("功能格子")) &&
                    commands.Any(label => label.Contains("文件格子设置")), "格子菜单缺少搜索或文件设置，或暴露多余功能格子");
                var windows = ((System.Collections.IEnumerable)probe["windows"]).Cast<Dictionary<string, object>>().ToArray();
                Require(windows.Count(entry => (bool)entry["search"] && (bool)entry["xaml"]) == 1, "未加载唯一的搜索格子");
                var dropped = windows.Single(entry => (string)entry["name"] == "拖入样本");
                var entriesAfterDrop = ((System.Collections.IEnumerable)dropped["entries"]).Cast<string>();
                var savedDrop = new GridStore(root).State.Tabs().Single(item => item.Name == "拖入样本");
                Require(Directory.GetFiles(Path.GetDirectoryName(dropFile), "拖入样本*").Length == 2 &&
                    entriesAfterDrop.SequenceEqual(new[] { dropFile, dropLink }) &&
                    savedDrop.Items.SequenceEqual(entriesAfterDrop) && Fingerprint(dropFile, dropLink) == dropOriginals,
                    "WinUI 拖入同名样本后显示、引用和原件不一致");
                foreach (string mode in new[] { "图标拖排", "列表拖排" })
                {
                    var live = windows.Single(entry => (string)entry["name"] == mode);
                    var entries = ((System.Collections.IEnumerable)live["entries"]).Cast<string>().ToArray();
                    var persisted = new GridStore(root).State.Tabs().Single(item => item.Name == mode);
                    Require(entries.Length == 2 && persisted.Sort == "manual" && entries.SequenceEqual(persisted.Items) &&
                        entries[0].EndsWith("B.txt") && File.ReadAllText(entries[0]) == "last" && File.ReadAllText(entries[1]) == "first",
                        mode + "未保存或显示手动顺序");
                }
                VerifyWinUISettings(app, root);
                int owner;
                var window = FindPreviewForm("隔离窗口 · 桌面格子", out owner);
                // 仅占用隔离会话的快照，跨过一次强制读取周期。随后必须仍能在原窗口切换显隐。
                using (File.Open(Path.Combine(session, "state.json"), FileMode.Open, FileAccess.Read, FileShare.None))
                    Thread.Sleep(1500);
                var beforeHide = Fingerprint(Path.Combine(root, "layout.json"));
                foreach (var hide in new[] { true, false })
                {
                    app.ToggleVisibility();
                    Wait(() =>
                    {
                        Application.DoEvents();
                        int flags;
                        return Native.IsWindow(window) && DwmGetWindowAttribute(window, 14, out flags, sizeof(int)) == 0 &&
                            ((flags & 1) != 0) == hide && app.QuickHidden == hide && app.Active;
                    }, 6500, "快速显隐未在原窗口更新遮罩 · " + hide);
                }
                Require(Fingerprint(Path.Combine(root, "layout.json")) == beforeHide, "临时显隐写入了布局");
                VerifyWinUIOpacity(app, root, session, window);
                WindowRect initial;
                Require(GetWindowRect(window, out initial) && initial.Bottom - initial.Top > 100, "始终展开的格子未展开");
                var moved = new Rectangle(initial.Left - 85, initial.Top + 90, initial.Right - initial.Left, initial.Bottom - initial.Top);
                app.Place(app.Store.State.Boxes[0], moved);
                Wait(() =>
                {
                    Application.DoEvents();
                    WindowRect actual;
                    return GetWindowRect(window, out actual) && Math.Abs(actual.Left - moved.Left) < 20 &&
                        Math.Abs(actual.Top - moved.Top) < 20 && actual.Bottom - actual.Top > 100;
                }, 6500, "位置同步重建了格子，或导致格子收起");
                app.Edit(state => state.Boxes[0].SetCollapseMode(GridBox.Click));
                Wait(() =>
                {
                    Application.DoEvents();
                    WindowRect actual;
                    return GetWindowRect(window, out actual) && actual.Bottom - actual.Top < 90;
                }, 6500, "切换为单击展开后未在原窗口收起");
                app.Edit(state => state.Boxes[0].SetCollapseMode(GridBox.Expanded));
                Wait(() =>
                {
                    Application.DoEvents();
                    WindowRect actual;
                    return GetWindowRect(window, out actual) && actual.Bottom - actual.Top > 100 &&
                        Math.Abs(actual.Left - moved.Left) < 20 && Math.Abs(actual.Top - moved.Top) < 20;
                }, 6500, "切回始终展开后没有回到拖动结束的位置");
                app.Edit(state =>
                {
                    state.Boxes[0].Current().Name = "原窗改名";
                    state.Boxes[0].Current().List = true;
                    state.Boxes[0].Current().StackByType = true;
                    state.Boxes[0].Current().ChangeSort("name");
                    state.Boxes[0].PositionLocked = true;
                    state.Boxes[0].ExpansionDirection = "Down";
                });
                Wait(() =>
                {
                    Application.DoEvents();
                    return Title(window) == "原窗改名 · 桌面格子";
                }, 6500, "格子改名后没有更新原有 WinUI 窗口");
                app.Edit(state =>
                {
                    state.Boxes[0].SetCollapseMode(GridBox.SystemDefault);
                    state.SetDefaultCollapseMode(GridBox.Click);
                });
                Wait(() =>
                {
                    Application.DoEvents();
                    WindowRect actual;
                    return GetWindowRect(window, out actual) && actual.Bottom - actual.Top < 90;
                }, 6500, "跟随默认的格子未应用单击展开模式");
                app.Edit(state => state.SetDefaultCollapseMode(GridBox.Expanded));
                Wait(() =>
                {
                    Application.DoEvents();
                    WindowRect actual;
                    return GetWindowRect(window, out actual) && actual.Bottom - actual.Top > 100;
                }, 6500, "更改默认展开方式后未在原窗口展开");
                app.Edit(state => state.Boxes[0].Hidden = true);
                Wait(() => { Application.DoEvents(); return !Native.IsWindow(window); }, 6500, "隐藏格子后仍显示旧窗口");
                app.Edit(state => state.Boxes[0].Hidden = false);
                int restoredOwner;
                var restored = FindPreviewForm("原窗改名 · 桌面格子", out restoredOwner);
                Require(restored != window && owner == restoredOwner, "重新显示格子启动了新的界面进程");
                var capsuleNames = new[] { "图标拖排", "列表拖排" };
                var handles = capsuleNames.Select(name => new IntPtr(Convert.ToInt64(
                    windows.Single(entry => (string)entry["name"] == name)["handle"]))).ToArray();
                foreach (bool reverse in new[] { false, true })
                {
                    app.Edit(state =>
                    {
                        state.CapsuleBar = "Horizontal";
                        var members = capsuleNames.Select(name => state.Boxes.Single(box => box.Current().Name == name)).ToArray();
                        foreach (var member in members) member.SetCollapseMode(GridBox.Click);
                        if (reverse) Array.Reverse(members);
                        state.OrderCapsules(members.Select(member => member.Id).ToArray());
                    });
                    Wait(() =>
                    {
                        Application.DoEvents();
                        WindowRect a, b;
                        return GetWindowRect(handles[0], out a) && GetWindowRect(handles[1], out b) &&
                            a.Bottom - a.Top < 90 && b.Bottom - b.Top < 90 && Math.Abs(a.Top - b.Top) <= 2 &&
                            (reverse ? b.Left < a.Left : a.Left < b.Left);
                    }, 8000, "横向胶囊栏未在原窗口应用顺序 · " + reverse);
                }
                var group = app.Store.State.Boxes[0];
                var action = new GridRenderRequest { Box = group.Id, Tab = group.Active, Setting = "dissolve",
                    Value = string.Join(",", group.Tabs.Select(member => member.Id)) };
                GridRendererSession.ApplySetting(app.Store, action, app.DisplayChoices());
                app.RefreshAfterSettings();
                var separate = FindPreviewForm("拆分样本 · 桌面格子", out restoredOwner);
                Require(restoredOwner == owner && Native.IsWindowVisible(restored), "解散时关闭了原格子或重启了渲染器");
                app.Undo();
                Wait(() => { Application.DoEvents(); return !Native.IsWindow(separate); }, 6500, "撤销解散后拆出窗口仍存在");
                action.Setting = "remove-box";
                GridRendererSession.ApplySetting(app.Store, action, app.DisplayChoices());
                app.RefreshAfterSettings();
                Wait(() => { Application.DoEvents(); return !Native.IsWindow(restored); }, 6500, "删除整组后格子仍显示");
                app.Undo();
                FindPreviewForm("原窗改名 · 桌面格子", out restoredOwner);
                Require(restoredOwner == owner && app.Store.State.Boxes[0].Tabs.Count == 2 &&
                    File.ReadAllText(left) == "left stack" && File.ReadAllText(right) == "right stack",
                    "撤销删除整组后没有恢复标签或改变了文件");
                Require(new Recovery(root).Current() == null, "隔离 WinUI 会话发起了 Explorer 交接");
            }
            finally { app.Stop(true); }
        }
    }

    private static void VerifyWinUIOpacity(GridApplication app, string root, string session, IntPtr window)
    {
        app.Edit(state => GridPreferences.Set(state, "WidgetOpacity", "0.45"));
        Wait(() =>
        {
            Application.DoEvents();
            var state = LocalJson.TryRead<GridRenderState>(Path.Combine(session, "state.json"));
            return state != null && state.Preferences["WidgetOpacity"] == "0.45";
        }, 6500, "透明度变更未同步到原 WinUI 会话");
        var saved = new GridStore(root).State;
        Require(saved.Preferences["WidgetMaterialType"] == "Acrylic" &&
            saved.Preferences["WidgetMaterialIntensity"] == "0.55" &&
            saved.Preferences["WidgetOpacity"] == "0.45" &&
            saved.Boxes[1].UseCustomOpacity && saved.Boxes[1].Opacity == 35 &&
            Native.IsWindowVisible(window), "格子外观或单格覆盖未保留");
    }

    private static void VerifyWinUISettings(GridApplication app, string root)
    {
        File.WriteAllText(Path.Combine(root, "test-reference-settings.request"), "isolated settings");
        Require(app.ShowSettings("CapsuleMode"), "设置窗口未启动");
        string session = Directory.GetDirectories(root, "deskbox-renderer-*").Single(directory =>
        {
            var state = LocalJson.TryRead<GridRenderState>(Path.Combine(directory, "state.json"));
            return state != null && state.SettingsOnly;
        });
        string ready = Path.Combine(session, "preview-ready.json");
        string error = Path.Combine(session, "preview-error.txt");
        Wait(() => { Application.DoEvents(); return File.Exists(ready); }, 30000, "设置窗口未完成首帧",
            () => File.Exists(error) ? File.ReadAllText(error) : "");
        var identity = new JavaScriptSerializer().Deserialize<Dictionary<string, object>>(File.ReadAllText(ready));
        var window = new IntPtr(Convert.ToInt64(identity["handle"]));
        Require(Native.IsWindowVisible(window), "设置窗口不可见");
        string reportFile = Path.Combine(session, "settings-test.json");
        Wait(() => { Application.DoEvents(); return File.Exists(reportFile); }, 12000, "WinUI 设置页验证未完成",
            () => File.Exists(error) ? File.ReadAllText(error) : "");
        var report = new JavaScriptSerializer().Deserialize<Dictionary<string, object>>(File.ReadAllText(reportFile));
        var categories = ((System.Collections.IEnumerable)report["categories"]).Cast<string>().ToArray();
        Require(categories.SequenceEqual(new[] { "常规", "外观", "胶囊模式", "文件格子", "功能格子", "快捷与交互", "诊断与维护", "关于" }),
            "设置分类与 DeskBox 固定版本不一致");
        Require((int)report["pages"] == 30 && (int)report["disabled"] > 0, "设置详情页或未接入提示缺失");
        Require(new GridStore(root).State.CapsuleBar == "Horizontal", "WinUI 胶囊排列开关未通过设置会话保存");
        Require(new GridStore(root).State.Preferences["ShowFileExtensions"] == "true",
            "WinUI 文件后缀名开关未通过设置会话保存");
        Require(app.ShowSettings("About"), "不能复用设置窗口");
        Wait(() => { Application.DoEvents(); return Native.IsWindowVisible(window) &&
            LocalJson.Read<GridRenderState>(Path.Combine(session, "state.json")).SettingsPage == "About"; },
            4000, "设置窗口路由切换失败");
        Require(PostMessage(window, 0x10, IntPtr.Zero, IntPtr.Zero), "无法关闭设置窗口");
        Wait(() => { Application.DoEvents(); return !Native.IsWindowVisible(window); }, 6500, "设置窗口关闭后仍可见");
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetProp(IntPtr window, string name);

    // 用隐藏桌面中的自有窗口模拟原列表，验证就绪、退出与命中标记。绝不对真实 Explorer 发消息。
    private static void VerifyNativeHandoff(string root)
    {
        Directory.CreateDirectory(root);
        string grouped = Path.Combine(root, "格内.txt"), outside = Path.Combine(root, "格外.txt");
        File.WriteAllText(grouped, "inside");
        File.WriteAllText(outside, "outside");
        string originals = Fingerprint(grouped, outside);
        string sessionRoot = root + "-renderer";
        using (var renderer = new GridRendererSession(sessionRoot))
        using (var parent = new Form { FormBorderStyle = FormBorderStyle.None, Size = new Size(880, 600) })
        using (var original = new ListView { Dock = DockStyle.Fill })
        using (var surface = new DesktopFolderView())
        {
            parent.Controls.Add(original);
            parent.Show();
            var lease = new GridLease { Owner = WindowIdentity.Read(parent.Handle), Desktop = WindowIdentity.Read(original.Handle) };
            var state = GridState.Empty();
            var box = state.Add("交接", null);
            state.Attach(box.Active, new[] { grouped });
            var excluded = DesktopFolderView.Exclusions(state.Tabs(), new[] { root });
            renderer.Publish(new[] { GridRenderBox.At(box, parent.Bounds) }, new[] { grouped, outside }, true,
                desktopItems: excluded);
            string session = Directory.GetDirectories(sessionRoot, "deskbox-renderer-*").Single();
            Func<GridRenderState> read = () => LocalJson.Read<GridRenderState>(Path.Combine(session, "state.json"));
            surface.PrepareFixture(root, excluded, parent.Handle);
            Require(!DesktopFolderView.Active(lease) && original.Visible && read().Files.Contains(grouped) &&
                read().Boxes.Single().Box.Current().Items.Count == 0, "筛选未就绪就隐藏原列表、重复显示或拒绝后续拖放");
            Wait(() =>
            {
                Application.DoEvents();
                return surface.Ready() && ShellIcons.Layout.Capture(surface.Items).Positions.ContainsKey(outside);
            }, 7500, "隔离系统列表未就绪");
            surface.Present(parent.Handle);
            Application.DoEvents();
            Require(DesktopFolderView.Active(lease) && !surface.HandoffComplete(lease.Desktop.Hwnd),
                "原列表仍显示时过早确认了交接");
            IntPtr shell;
            surface.View.GetWindow(out shell);
            var list = Native.FindWindowEx(shell, IntPtr.Zero, "SysListView32", null);
            Require(list != IntPtr.Zero && Native.IsWindowVisible(list) &&
                GetProp(list, "SoulDesk.DesktopGrid.ShellView") != IntPtr.Zero, "系统文件列表未显示或缺少命中标记");
            // 仅让隐藏测试桌面里的自建列表让位，真实 Explorer 不参与。
            original.Hide();
            Require(surface.HandoffComplete(lease.Desktop.Hwnd) && DesktopFolderView.Active(lease), "列表交接未完成");
            renderer.PublishDesktopVisibility(surface.Excluded);
            var shown = ShellIcons.Layout.Capture(surface.Items).Positions;
            Require(!shown.ContainsKey(grouped) && shown.ContainsKey(outside) &&
                read().Boxes.Single().Box.Current().Items.Single() == grouped, "交接后格内外显示不互斥");
            surface.Hide();
            Require(!DesktopFolderView.Active(lease), "筛选视图消失后原桌面仍会被隐藏");
            renderer.PublishDesktopVisibility(null);
            original.Show();
            Require(read().Boxes.Single().Box.Current().Items.Count == 0 && box.Current().Items.Single() == grouped &&
                Fingerprint(grouped, outside) == originals, "交还列表时原文件或引用被改变");
            surface.Present(parent.Handle);
            DesktopFolderView.Withdraw(parent.Handle);
            Require(!DesktopFolderView.Active(lease) && original.Visible, "移出最后一项后仍占用原列表");
        }
    }

    private static void VerifySurfaces(string root)
    {
        Native.DpiAware();
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        string fixtures = Path.Combine(root, "fixtures");
        string mapped = Path.Combine(fixtures, "映射资料");
        Directory.CreateDirectory(mapped);
        string document = Path.Combine(fixtures, "隔离报告.txt");
        string dropFile = Path.Combine(fixtures, "拖放样例.txt");
        File.WriteAllText(document, "isolated fixture");
        File.WriteAllText(dropFile, "unchanged drop fixture");
        File.WriteAllText(Path.Combine(mapped, "目录样本.txt"), "mapped fixture");
        string gridId = null, mappedId = null, mappedTab = null;
        using (var app = new GridApplication(root, true, null))
        {
            app.Edit(state =>
            {
                var one = state.Add("项目格子", null);
                gridId = one.Id;
                one.Current().ChangeSort("name");
                state.Attach(one.Current().Id, new[] { document });
                var two = state.Add("映射格子", mapped);
                mappedId = two.Id;
                mappedTab = two.Current().Id;
            });
            Application.DoEvents();
            var grid = Application.OpenForms.OfType<GridSurface>().Single(surface => surface.Box.Id == gridId);
            int height = grid.ScreenBounds.Height;
            Require(Descendants(grid).OfType<GridFile>().Any(item => item.Text == "隔离报告.txt"), "格子中文件引用未渲染");
            var dropTarget = Descendants(grid).OfType<FlowLayoutPanel>().Single(panel => panel.AllowDrop);
            var dropData = new DataObject(DataFormats.FileDrop, new[] { dropFile });
            var effects = DragDropEffects.Link | DragDropEffects.Move;
            var drop = new DragEventArgs(dropData, 0, 0, 0, effects, DragDropEffects.None);
            var flags = System.Reflection.BindingFlags.Instance | System.Reflection.BindingFlags.NonPublic;
            typeof(Control).GetMethod("OnDragEnter", flags).Invoke(dropTarget, new object[] { drop });
            Require(drop.Effect == DragDropEffects.Link, "桌面文件拖放必须选择链接效果");
            typeof(Control).GetMethod("OnDragDrop", flags).Invoke(dropTarget, new object[] { drop });
            Application.DoEvents();
            grid = Application.OpenForms.OfType<GridSurface>().Single(surface => surface.Box.Id == gridId);
            Require(grid.Box.Current().Sort == "name" && grid.Box.Current().Items.Contains(dropFile) &&
                File.ReadAllText(dropFile) == "unchanged drop fixture",
                "拖放时未原地加入文件");
            var before = Descendants(grid).OfType<GridFile>().Single(item => item.Text == "隔离报告.txt");
            typeof(Control).GetMethod("OnDragEnter", flags).Invoke(before, new object[] { drop });
            typeof(Control).GetMethod("OnDragDrop", flags).Invoke(before, new object[] { drop });
            Application.DoEvents();
            grid = Application.OpenForms.OfType<GridSurface>().Single(surface => surface.Box.Id == gridId);
            Require(grid.Box.Current().Sort == "manual" &&
                grid.Box.Current().Items.SequenceEqual(new[] { dropFile, document }), "拖到格子图标上没有保存排序");
            var originalBounds = grid.ScreenBounds;
            var menuButton = Descendants(grid).OfType<Button>().Single(button => button.AccessibleName == "格子菜单");
            menuButton.PerformClick();
            var menu = grid.ContextMenuStrip;
            Require(menu.Visible, "格子菜单未打开");
            menu.Close();
            Require(!menu.IsDisposed, "关闭格子菜单后菜单意外释放");
            menuButton.PerformClick();
            Require(grid.ContextMenuStrip == menu && menu.Visible, "格子菜单不能重复打开");
            menu.Items.OfType<ToolStripMenuItem>().Single(item => item.Text == "列表视图").PerformClick();
            Application.DoEvents();
            grid = Application.OpenForms.OfType<GridSurface>().Single(surface => surface.Box.Id == gridId);
            Require(grid.Box.Current().List && menu.IsDisposed, "菜单切换视图后菜单生命周期错误");
            Descendants(grid).OfType<Button>().Single(button => button.AccessibleName == "折叠格子").PerformClick();
            Application.DoEvents();
            grid = Application.OpenForms.OfType<GridSurface>().Single(surface => surface.Box.Id == gridId);
            Require(grid.Box.Collapsed && grid.ScreenBounds.Height < height && grid.ScreenBounds.Width < originalBounds.Width,
                "折叠后的界面没有收成短胶囊");
            Descendants(grid).OfType<Button>().Single(button => button.AccessibleName == "展开格子").PerformClick();
            Application.DoEvents();
            app.Edit(state => state.MoveTab(mappedId, mappedTab, gridId));
            Application.DoEvents();
            grid = Application.OpenForms.OfType<GridSurface>().Single();
            Require(Descendants(grid).OfType<Button>().Any(button => button.Text == "项目格子") &&
                Descendants(grid).OfType<GridFile>().Any(item => item.Text == "目录样本.txt"), "标签或映射内容未渲染");
            Descendants(grid).OfType<Button>().Single(button => button.Text == "项目格子").PerformClick();
            Application.DoEvents();
            grid = Application.OpenForms.OfType<GridSurface>().Single();
            Require(grid.Box.Current().Name == "项目格子" &&
                Descendants(grid).OfType<GridFile>().Any(item => item.Text == "拖放样例.txt"), "标签点击未切换格子内容");
            app.ShowSearch();
            var search = Application.OpenForms.OfType<GridSearch>().Single();
            app.ShowSearch();
            Require(Application.OpenForms.OfType<GridSearch>().Single() == search, "重复搜索打开了额外窗口");
            GridPreferences.Set(app.Store.State, "Theme", "Light");
            search.ApplyTheme();
            Require(search.BackColor.GetBrightness() > .8f, "搜索未使用格子的浅色主题");
            GridPreferences.Set(app.Store.State, "Theme", "Dark");
            search.ApplyTheme();
            Require(search.BackColor.GetBrightness() < .3f, "搜索未使用格子的深色主题");
            GridPreferences.Set(app.Store.State, "Theme", null);
            var searchInput = Descendants(search).OfType<TextBox>().Single();
            var searchRows = Descendants(search).OfType<ListBox>().Single();
            searchInput.Text = "=(10+2)*0.5";
            Wait(() =>
            {
                Application.DoEvents();
                return searchRows.Items.Count == 1 && ((SearchResult)searchRows.Items[0]).Name == "6";
            }, 5000, "搜索窗没有返回精确算式结果");
            searchInput.Text = "拖放样例";
            searchInput.Text = "隔离报告";
            Wait(() =>
            {
                Application.DoEvents();
                return searchRows.Items.Count == 1 && ((SearchResult)searchRows.Items[0]).Path == document;
            }, 5000, "全局搜索预览未返回隔离文件");
            search.Dispose();
            string output = Path.Combine(root, "backup.json");
            app.Export(output);
            app.Edit(state => state.RemoveBox(gridId));
            app.Import(output);
            Require(app.Store.State.Boxes.Single().Tabs.Count == 2 && File.ReadAllText(document) == "isolated fixture",
                "导入未恢复标签组或更改了测试项目");
            Require(new Recovery(root).Current() == null, "隔离预览发起了 Explorer 交接");
            var manager = Application.OpenForms.OfType<GridManager>().Single();
            VerifyManagerSettings(app, manager, root);
            VerifyNativeHandoff(Path.Combine(root, "native-handoff"));
            Require(PostMessage(manager.Handle, 0x10, IntPtr.Zero, IntPtr.Zero), "无法发送测试关闭消息");
            Wait(() =>
            {
                Application.DoEvents();
                return !Application.OpenForms.OfType<GridManager>().Any();
            }, 5000, "隔离预览关闭后仍有管理窗口");
        }
    }

    private static void VerifyManagerSettings(GridApplication app, GridManager manager, string root)
    {
        var controls = Descendants(manager).ToArray();
        var buttons = controls.OfType<Button>().ToArray();
        buttons.Single(item => item.Text == "桌面整理").PerformClick();
        Require(buttons.Single(item => item.Text == "预览整理").Visible &&
            !buttons.Single(item => item.Text == "新建格子").Visible, "桌面整理未切换到独立分区");
        buttons.Single(item => item.Text == "设置").PerformClick();
        manager.Size = manager.MinimumSize;
        Application.DoEvents();
        var sections = controls.OfType<RadioButton>().ToDictionary(item => item.Text);
        Require(sections.Values.All(item => item.Visible && item.Parent.ClientRectangle.Contains(item.Bounds) &&
            TextRenderer.MeasureText(item.Text, item.Font, Size.Empty, TextFormatFlags.NoPadding).Width + 6 <= item.ClientSize.Width),
            "最小窗口宽度下设置分区标题被截断");
        var combos = controls.OfType<ComboBox>().ToDictionary(item => item.AccessibleName);
        var switches = controls.OfType<CheckBox>().ToDictionary(item => item.AccessibleName);
        var commit = typeof(ComboBox).GetMethod("OnSelectionChangeCommitted",
            System.Reflection.BindingFlags.Instance | System.Reflection.BindingFlags.NonPublic);
        Action<string, int> choose = (name, index) =>
        {
            var picker = combos[name];
            Require(picker.Visible && picker.Enabled, name + " 无法操作");
            picker.SelectedIndex = index;
            commit.Invoke(picker, new object[] { EventArgs.Empty });
        };

        Require(sections["布局与展开"].Checked && !combos["胶囊间距"].Enabled, "布局默认分区或胶囊间距联动错误");
        choose("默认展开方式", 2);
        choose("胶囊栏布局", 2);
        choose("胶囊间距", 14);
        switches["联动拖动"].Checked = false;
        var persisted = new GridStore(root).State;
        Require(persisted.DefaultCollapseMode == GridBox.Expanded && !persisted.CoordinatedMove &&
            persisted.CapsuleBar == "Vertical" && persisted.CapsuleSpacing == 14, "全局布局设置未正确保存");

        sections["单格设置"].Checked = true;
        choose("单格展开方式", 0);
        choose("显示器绑定", 1);
        switches["锁定位置"].Checked = true;
        switches["锁定大小"].Checked = true;
        var box = new GridStore(root).State.Boxes.Single();
        Require(box.BoundMonitor == "@primary" && box.DisplayMode == GridBox.SystemDefault &&
            box.LocksPosition && box.LocksSize, "单格设置未持久化");

        sections["整理与堆栈"].Checked = true;
        switches["自动归类"].Checked = true;
        switches["包含公共桌面"].Checked = true;
        persisted = new GridStore(root).State;
        Require(persisted.AutoSort && persisted.IncludePublic &&
            buttons.Single(item => item.Text == "编辑规则").Visible, "整理选项或堆栈编辑入口无效");

        sections["全局搜索"].Checked = true;
        Require(switches["Windows 搜索索引"].Visible && !switches["Windows 搜索索引"].Enabled &&
            buttons.Single(item => item.Text == "选择程序").Visible &&
            !buttons.Single(item => item.Text == "选择程序").Enabled, "搜索分区未保留隔离限制");
        sections["布局备份"].Checked = true;
        Require(buttons.Single(item => item.Text == "导出布局").Visible &&
            buttons.Single(item => item.Text == "导入布局").Visible, "设置未显示布局备份入口");
        app.Edit(state => state.SetDefaultCollapseMode(GridBox.Click));
        sections["布局与展开"].Checked = true;
        Require(combos["默认展开方式"].SelectedIndex == 1, "外部布局更新后设置显示旧值");
        app.Edit(state => state.RemoveBox(box.Id));
        sections["单格设置"].Checked = true;
        Require(!combos["当前格子"].Enabled && !combos["显示器绑定"].Enabled &&
            !switches["锁定位置"].Enabled, "无格子时还允许修改单格设置");
        buttons.Single(item => item.Text == "桌面格子").PerformClick();
        Require(combos["展开方式"].Visible && !combos["当前格子"].Visible, "返回格子列表时设置分区未隐藏");
    }

    private static IEnumerable<Control> Descendants(Control parent)
    {
        return parent.Controls.Cast<Control>().SelectMany(control => new[] { control }.Concat(Descendants(control)));
    }

    private static IntPtr FindProductWindow(int id)
    {
        IntPtr result = IntPtr.Zero;
        Native.EnumWindows((window, _) =>
        {
            uint pid;
            Native.GetWindowThreadProcessId(window, out pid);
            if (pid == id && Native.IsWindowVisible(window) && Title(window) == "SoulDesk · 桌面格子")
                result = window;
            return result == IntPtr.Zero;
        }, IntPtr.Zero);
        return result;
    }

    private static string ManagerContents(IntPtr manager)
    {
        var names = new List<string>();
        EnumChildWindows(manager, (window, _) =>
        {
            string name = Title(window, true);
            if (name.Length != 0) names.Add(name);
            return true;
        }, IntPtr.Zero);
        return string.Join(" ", names);
    }

    private static string Title(IntPtr window, bool control = false)
    {
        var buffer = new StringBuilder(256);
        if (control)
        {
            IntPtr result;
            ReadControlText(window, 0xD, new IntPtr(buffer.Capacity), buffer, 2, 350, out result);
        }
        else
            GetWindowText(window, buffer, buffer.Capacity);
        return buffer.ToString();
    }

    private static string Error(string root)
    {
        var files = new[] { "last-error.json", "guard-error.json", "attach-error.json", "lease.json", "ready.json", "done.json" }
            .Select(name => Path.Combine(root, name)).Where(File.Exists).ToArray();
        return files.Length == 0 ? "没有错误报告" : string.Join(" ", files.Select(path =>
            Path.GetFileName(path) + "=" + File.ReadAllText(path)));
    }

    private static List<DesktopItem> ReadIcons(string document, string shortcut)
    {
        var shell = ShellDesktop.Find();
        if (shell == null || !Native.IsWindowVisible(shell.View.Hwnd)) return null;
        try
        {
            var items = shell.Capture();
            var first = items.SingleOrDefault(item => References.Equal(document, item.Id));
            var next = items.SingleOrDefault(item => References.Equal(shortcut, item.Id));
            return first != null && next != null ? new List<DesktopItem> { first, next } : null;
        }
        catch (InvalidOperationException) { return null; }
        catch (ElementNotAvailableException) { return null; }
    }

    private static string Fingerprint(params string[] files)
    {
        using (var hash = SHA256.Create())
            return string.Join("|", files.Select(file => file + ":" + File.GetAttributes(file) + ":" +
                Convert.ToBase64String(hash.ComputeHash(File.ReadAllBytes(file)))));
    }

    private static Process Start(string file, string args)
    {
        return Process.Start(new ProcessStartInfo(file, args) { UseShellExecute = false, CreateNoWindow = true });
    }

    private static Point CenterIcon(Rectangle bounds)
    {
        return new Point(bounds.Left + bounds.Width / 2, bounds.Top + Math.Min(20, bounds.Height / 2));
    }

    private static int HitPid(Point point)
    {
        uint pid;
        Native.GetWindowThreadProcessId(WindowFromPoint(point), out pid);
        return (int)pid;
    }

    private static void DoubleClickAndCheck(Point point, string stage)
    {
        if (File.Exists(Clicked)) File.Delete(Clicked);
        SetCursorPos(point.X, point.Y);
        Thread.Sleep(180);
        for (int i = 0; i < 2; i++)
        {
            mouse_event(2, 0, 0, 0, UIntPtr.Zero);
            Thread.Sleep(45);
            mouse_event(4, 0, 0, 0, UIntPtr.Zero);
            Thread.Sleep(75);
        }
        Wait(() => File.Exists(Clicked), 35000, stage + "实际双击没有运行测试快捷方式 · " + point);
    }

    private static void Trace(string message)
    {
        Console.WriteLine(message);
        if (Directory.Exists(GuestRoot))
            File.AppendAllText(Path.Combine(GuestRoot, "grid-run.log"), message + Environment.NewLine);
        try
        {
            using (var serial = new SerialPort("COM1", 115200))
            {
                serial.Encoding = new UTF8Encoding(false);
                serial.Open();
                serial.WriteLine(message.Replace("\r", " ").Replace("\n", " "));
            }
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }

    private static void Require(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }

    private static void Wait(Func<bool> condition, int timeout, string message, Func<string> details = null)
    {
        var watch = Stopwatch.StartNew();
        while (watch.ElapsedMilliseconds < timeout)
        {
            if (condition()) return;
            Thread.Sleep(130);
        }
        throw new TimeoutException(message + (details == null ? "" : " · " + details()));
    }

    [DllImport("user32.dll")] private static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int GetClassName(IntPtr window, StringBuilder name, int length);
    [DllImport("user32.dll")]
    private static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr wParam, IntPtr lParam,
        uint flags, uint timeout, out UIntPtr result);
    [DllImport("user32.dll")] private static extern bool EnumChildWindows(IntPtr window, Native.WindowVisitor visitor, IntPtr state);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr window, StringBuilder title, int length);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, EntryPoint = "SendMessageTimeoutW")]
    private static extern IntPtr ReadControlText(IntPtr window, uint message, IntPtr capacity, StringBuilder text, uint flags, uint timeout, out IntPtr result);
    [DllImport("user32.dll")] private static extern IntPtr GetParent(IntPtr window);
    [DllImport("user32.dll")] private static extern int GetDlgCtrlID(IntPtr window);
    [DllImport("user32.dll")] private static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] private static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] private static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
    [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr window, uint message, IntPtr wparam, IntPtr lparam);
    [DllImport("kernel32.dll")] private static extern IntPtr OpenThread(uint mask, bool inherit, uint thread);
    [DllImport("kernel32.dll")] private static extern uint SuspendThread(IntPtr thread);
    [DllImport("kernel32.dll")] private static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32.dll")] private static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
    [DllImport("kernel32.dll")] private static extern bool GetExitCodeProcess(IntPtr process, out uint exit);
    [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] private static extern IntPtr GetThreadDesktop(uint thread);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct StartupInfo
    {
        public int Size;
        public string Reserved, Desktop, Title;
        public uint X, Y, Width, Height, Rows, Columns, Fill, Flags;
        public ushort Show, ReservedLength;
        public IntPtr ReservedPointer, Input, Output, Error;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct ProcessInfo { public IntPtr Process, Thread; public int Id, ThreadId; }
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] private static extern bool CreateProcess(
        string application, StringBuilder command, IntPtr processAttributes, IntPtr threadAttributes, bool inherit, uint flags,
        IntPtr environment, string workingDirectory, ref StartupInfo startup, out ProcessInfo process);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern bool GetUserObjectInformation(IntPtr handle,
        int index, StringBuilder name, uint length, out uint required);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)] private static extern IntPtr CreateDesktop(string name, IntPtr device,
        IntPtr mode, uint flags, uint access, IntPtr attributes);
    [DllImport("user32.dll")] private static extern bool CloseDesktop(IntPtr desktop);
}
