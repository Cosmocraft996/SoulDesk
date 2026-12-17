using System;
using System.Collections.Generic;
using System.Drawing;
using System.Linq;

namespace SoulDesk.DesktopGrid
{
    // 预览与实际窗口共用物理坐标。只在明确排布或拖动时保存位置，断屏回落不覆盖原布局。
    internal static class GridLayout
    {
        internal static GridRenderBox[] Place(GridState state, GridDisplayInfo[] screens, string topology,
            Dictionary<string, Rectangle> hints, string disconnect, bool arrange = false)
        {
            if (screens.Length == 0) return new GridRenderBox[0];
            var primary = screens.FirstOrDefault(screen => screen.Primary) ?? screens[0];
            var shared = state.PrimaryPositions(primary.Id);
            var ids = screens.Select(screen => screen.Id).ToArray();
            var occupied = screens.ToDictionary(screen => screen, screen => new List<Rectangle>());
            var planned = new Dictionary<string, GridRenderBox>();
            var pending = new List<GridRenderBox>();
            int defaultWidth = GridPreferences.Integer(state, "DefaultWidgetWidth", 324);
            foreach (var box in state.Boxes)
            {
                var binding = box.BoundMonitor;
                var bound = binding == "@primary" ? primary : screens.FirstOrDefault(screen => screen.Id == binding);
                var pos = state.Position(topology, box.Id, ids, binding == null || bound == primary ? shared : null);
                bool offline = binding != null && bound == null;
                if (pos == null && offline)
                    pos = state.Position(topology, box.Id, new[] { binding });
                var display = bound ?? (pos == null ? null : screens.FirstOrDefault(screen => screen.Id == pos.Monitor)) ?? primary;
                var work = display.Work;
                int width = Math.Min(work.Width, display.Pixels(pos != null ? pos.Width : defaultWidth));
                int height = Math.Min(work.Height, display.Pixels(pos != null ? pos.Height :
                    box.Tabs.Count == 1 && box.Current().Search ? 112 : 255));
                var item = GridRenderBox.At(offline && disconnect == "collapse" ? box.OfflineCapsule() : box,
                    new Rectangle(0, 0, width, height), new Size(display.Logical(width), display.Logical(height)));
                item.Display = display;
                item.Offline = offline;
                planned.Add(box.Id, item);
                if (pos == null || (arrange && !box.LocksPosition && !box.Hidden && !offline))
                {
                    pending.Add(item);
                    continue;
                }
                item.X = work.Left + (int)Math.Round((work.Width - width) * pos.X);
                item.Y = work.Top + (int)Math.Round((work.Height - height) * pos.Y);
                if (!box.Hidden) occupied[display].Add(new Rectangle(item.X, item.Y, width, height));
            }
            // 已经出现的格子优先维持原位，用户锁定的格子也不因一键排布而移动。
            foreach (var item in pending.OrderByDescending(it => it.Box.LocksPosition).ThenByDescending(it => hints.ContainsKey(it.Box.Id)))
            {
                var work = item.Display.Work;
                var used = occupied[item.Display];
                Rectangle rect;
                bool keep = hints.TryGetValue(item.Box.Id, out rect) && rect.Size == new Size(item.Width, item.Height) &&
                    work.Contains(rect) && (item.Box.LocksPosition || (!arrange && !used.Any(other => other.IntersectsWith(rect))));
                if (!keep)
                    rect = FreeSpace(work, item.Width, item.Height, item.Display.Pixels(12), used);
                item.X = rect.X;
                item.Y = rect.Y;
                if (!item.Box.Hidden) used.Add(rect);
                if (!arrange) hints[item.Box.Id] = rect;
            }
            foreach (var key in hints.Keys.Where(id => !planned.ContainsKey(id)).ToArray()) hints.Remove(key);
            return state.Boxes.Select(box => planned[box.Id]).ToArray();
        }

        private static Rectangle FreeSpace(Rectangle work, int width, int height, int gap, List<Rectangle> used)
        {
            int right = Math.Max(work.Left, work.Right - width - gap);
            int top = Math.Min(work.Bottom - height, work.Top + gap);
            var xs = used.Select(rect => rect.Left - width - gap).Where(x => x >= work.Left)
                .Concat(new[] { right, work.Left }).Distinct().OrderByDescending(x => x).ToArray();
            var ys = used.Select(rect => rect.Bottom + gap).Where(y => y <= work.Bottom - height)
                .Concat(new[] { top }).Distinct().OrderBy(y => y).ToArray();
            foreach (var x in xs)
                foreach (var y in ys)
                {
                    var rect = new Rectangle(x, y, width, height);
                    if (!used.Any(area => area.IntersectsWith(rect))) return rect;
                }
            // 屏幕已放不下完整格子时，逐级错开标题，始终留在工作区内。
            int offset = used.Count % 9;
            return new Rectangle(Math.Max(work.Left, right - offset * gap),
                Math.Min(work.Bottom - height, top + offset * gap * 3), width, height);
        }

        internal static void Save(GridState state, GridRenderBox[] plan, string topology, bool bind)
        {
            string primary = plan.Where(item => item.Display.Primary).Select(item => item.Display.Id).FirstOrDefault();
            foreach (var item in plan.Where(entry => !entry.Box.Hidden && !entry.Offline))
            {
                var box = state.Boxes.Single(entry => entry.Id == item.Box.Id);
                if (!bind && box.LocksPosition) continue;
                if (bind) box.BoundMonitor = item.Display.Id;
                var work = item.Display.Work;
                state.Place(topology, box.Id, new GridPosition {
                    Monitor = item.Display.Id, X = (double)(item.X - work.Left) / Math.Max(1, work.Width - item.Width),
                    Y = (double)(item.Y - work.Top) / Math.Max(1, work.Height - item.Height),
                    Width = Math.Max(144, item.LogicalWidth), Height = Math.Max(80, item.LogicalHeight)
                }, primary);
            }
        }
    }
}
