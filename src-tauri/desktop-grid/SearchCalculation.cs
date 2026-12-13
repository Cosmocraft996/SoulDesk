using System;
using System.Globalization;

namespace SoulDesk.DesktopGrid
{
    // 只识别十进制四则运算、百分数和括号。计算器不调用脚本引擎或系统命令。
    internal sealed class SearchCalculation
    {
        private string text;
        private int position;

        internal static bool TryCalculate(string input, out string answer)
        {
            answer = null;
            if (string.IsNullOrWhiteSpace(input) || input.Length > 120) return false;
            string value = input.Trim().TrimStart('=').TrimEnd('=').Trim()
                .Replace('×', '*').Replace('÷', '/').Replace('−', '-').Replace('（', '(').Replace('）', ')').Replace('％', '%');
            if (!input.StartsWith("=", StringComparison.Ordinal))
            {
                DateTime date;
                if (value.IndexOfAny(new[] { '+', '-', '*', '/', '%' }) < 0 ||
                    DateTime.TryParseExact(value, new[] { "yyyy-M-d", "yyyy/M/d" }, CultureInfo.InvariantCulture,
                        DateTimeStyles.None, out date)) return false;
            }
            var parser = new SearchCalculation { text = value };
            try
            {
                decimal number = parser.Expression(0);
                if (parser.position != value.Length) return false;
                answer = number.ToString("0.############################", CultureInfo.InvariantCulture);
                return true;
            }
            catch (ArithmeticException) { return false; }
            catch (FormatException) { return false; }
        }

        private bool Take(char ch)
        {
            while (position < text.Length && char.IsWhiteSpace(text[position])) position++;
            if (position >= text.Length || text[position] != ch) return false;
            position++;
            return true;
        }

        private decimal Expression(int depth)
        {
            decimal value = Product(depth);
            while (true)
                if (Take('+')) value += Product(depth);
                else if (Take('-')) value -= Product(depth);
                else return value;
        }

        private decimal Product(int depth)
        {
            decimal value = Factor(depth);
            while (true)
                if (Take('*')) value *= Factor(depth);
                else if (Take('/')) value /= Factor(depth);
                else return value;
        }

        private decimal Factor(int depth)
        {
            if (depth > 16) throw new FormatException();
            if (Take('-')) return -Factor(depth + 1);
            if (Take('+')) return Factor(depth + 1);
            decimal value;
            if (Take('('))
            {
                value = Expression(depth + 1);
                if (!Take(')')) throw new FormatException();
            }
            else
            {
                int start = position;
                while (position < text.Length && (text[position] == '.' || char.IsDigit(text[position]))) position++;
                value = decimal.Parse(text.Substring(start, position - start), NumberStyles.AllowDecimalPoint, CultureInfo.InvariantCulture);
            }
            return Take('%') ? value / 100m : value;
        }
    }
}
