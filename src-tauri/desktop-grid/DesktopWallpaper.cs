using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Windows.Forms;

namespace SoulDesk.DesktopGrid
{
    // 只读 Windows 的壁纸配置。离屏列表不能依赖 PaintDesktop，绘制过程中也不应反复解码图片。
    internal static class DesktopWallpaper
    {
        internal enum Position { Center, Tile, Stretch, Fit, Fill, Span }

        [StructLayout(LayoutKind.Sequential)]
        internal struct MonitorArea { internal int Left, Top, Right, Bottom; }

        [ComImport, Guid("B92B56A9-8B55-4E14-9A89-0199BBB6F93B"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        internal interface IDesktopWallpaper
        {
            void SetWallpaper();
            void GetWallpaper([MarshalAs(UnmanagedType.LPWStr)] string id, [MarshalAs(UnmanagedType.LPWStr)] out string path);
            void GetMonitorDevicePathAt(uint index, [MarshalAs(UnmanagedType.LPWStr)] out string id);
            void GetMonitorDevicePathCount(out uint count);
            [PreserveSig] int GetMonitorRECT([MarshalAs(UnmanagedType.LPWStr)] string id, out MonitorArea area);
            void SetBackgroundColor();
            void GetBackgroundColor(out int color);
            void SetPosition();
            void GetPosition(out Position position);
        }

        internal static Dictionary<Rectangle, string> ActiveMonitors(IDesktopWallpaper desktop, IEnumerable<Rectangle> screens)
        {
            // 壁纸记录可能包含已断开的屏幕。只接受 S_OK，且必须匹配全部在用屏幕才能交接。
            var missing = new HashSet<Rectangle>(screens);
            var monitors = new Dictionary<Rectangle, string>();
            uint count;
            desktop.GetMonitorDevicePathCount(out count);
            for (uint i = 0; i < count && missing.Count != 0; i++)
            {
                string id;
                MonitorArea rect;
                desktop.GetMonitorDevicePathAt(i, out id);
                if (desktop.GetMonitorRECT(id, out rect) != 0) continue;
                var area = Rectangle.FromLTRB(rect.Left, rect.Top, rect.Right, rect.Bottom);
                if (missing.Remove(area)) monitors.Add(area, id);
            }
            if (monitors.Count == 0 || missing.Count != 0)
                throw new InvalidOperationException("未找到桌面所在的显示器。");
            return monitors;
        }

        internal static Bitmap Load(Rectangle bounds)
        {
            var desktop = (IDesktopWallpaper)Activator.CreateInstance(
                Type.GetTypeFromCLSID(new Guid("C2CF3110-460E-4FC1-B9D0-8A1C0C9CC4BD")));
            Bitmap result = null;
            try
            {
                int color;
                Position position;
                var monitors = ActiveMonitors(desktop, Screen.AllScreens.Select(screen => screen.Bounds).Where(bounds.IntersectsWith));
                desktop.GetBackgroundColor(out color);
                desktop.GetPosition(out position);
                result = new Bitmap(bounds.Width, bounds.Height, PixelFormat.Format32bppPArgb);
                using (var canvas = Graphics.FromImage(result))
                {
                    canvas.Clear(ColorTranslator.FromWin32(color));
                    foreach (var monitor in monitors)
                    {
                        string path;
                        var area = monitor.Key;
                        desktop.GetWallpaper(monitor.Value, out path);
                        if (string.IsNullOrEmpty(path)) continue; // 纯色桌面
                        if (!References.IsLocalPath(path)) throw new InvalidOperationException("无法读取本机壁纸。");
                        area.Offset(-bounds.X, -bounds.Y);
                        if (position == Position.Span) area = new Rectangle(Point.Empty, bounds.Size);
                        using (var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
                        using (var image = Image.FromStream(file))
                            Draw(canvas, area, image, position);
                        if (position == Position.Span) break;
                    }
                }
                return result;
            }
            catch (Exception)
            {
                if (result != null) result.Dispose();
                throw new InvalidOperationException("无法读取 Windows 桌面背景。");
            }
            finally { Marshal.ReleaseComObject(desktop); }
        }

        internal static void Draw(Graphics canvas, Rectangle area, Image image, Position position)
        {
            var saved = canvas.Save();
            try
            {
                canvas.SetClip(area, CombineMode.Intersect);
                if (position == Position.Tile)
                {
                    using (var brush = new TextureBrush(image, WrapMode.Tile))
                    {
                        brush.TranslateTransform(area.X, area.Y);
                        canvas.FillRectangle(brush, area);
                    }
                    return;
                }
                var target = area;
                if (position != Position.Stretch)
                {
                    double x = (double)area.Width / image.Width, y = (double)area.Height / image.Height;
                    double scale = position == Position.Center ? 1 : position == Position.Fit ? Math.Min(x, y) : Math.Max(x, y);
                    int width = Math.Max(1, (int)Math.Round(image.Width * scale));
                    int height = Math.Max(1, (int)Math.Round(image.Height * scale));
                    target = new Rectangle(area.X + (area.Width - width) / 2, area.Y + (area.Height - height) / 2, width, height);
                }
                canvas.InterpolationMode = InterpolationMode.HighQualityBicubic;
                using (var attributes = new ImageAttributes())
                {
                    attributes.SetWrapMode(WrapMode.TileFlipXY);
                    canvas.DrawImage(image, target, 0, 0, image.Width, image.Height, GraphicsUnit.Pixel, attributes);
                }
            }
            finally { canvas.Restore(saved); }
        }
    }
}
