namespace GleanIt.App;

using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.System;

/// <summary>
/// 接你的产品：JellIt 与 SayIt 各一行。点一下去浏览器里同意，回来在这里核对六位数。与管理页「工具」里的一致。
/// 读不到后台程序时整块不出现。
/// </summary>
public sealed partial class YourProducts : UserControl
{
    private readonly LocalDaemon _daemon = new(LocalDaemon.DefaultHome);
    private readonly DispatcherTimer _wait = new() { Interval = TimeSpan.FromSeconds(2) };
    private readonly Dictionary<string, string> _failed = [];
    private IReadOnlyList<ProductRow> _rows = [];
    private bool _busy;

    public YourProducts()
    {
        InitializeComponent();
        _wait.Tick += (_, _) =>
        {
            _wait.Stop();
            Refresh();
        };
        Unloaded += (_, _) => _wait.Stop();
    }

    /// <summary>重新读一遍；窗口每次回到前面时调用。</summary>
    public async void Refresh()
    {
        if (_busy) return;
        _busy = true;
        try
        {
            var rows = (await _daemon.ProductsAsync()).Products;
            // 没变就不重画，免得正停在按钮上的焦点被拿走。
            if (Visibility == Visibility.Visible && rows.SequenceEqual(_rows)) Wait();
            else Show(rows);
        }
        catch (LocalDaemonException)
        {
            // 等着的时候断一下不收起，免得六位数闪没了。
            if (_rows.Any(row => row.Waiting)) Wait();
            else Visibility = Visibility.Collapsed;
        }
        finally
        {
            _busy = false;
        }
    }

    private async void Press(ProductRow row, ProductButton button)
    {
        if (button.Url is { } url)
        {
            await Launcher.LaunchUriAsync(new Uri(url));
            return;
        }
        if (_busy) return;
        _busy = true;
        try
        {
            var view = await _daemon.ProductActAsync(row.Product, button.Act);
            _failed.Remove(row.Product);
            Show(view.Products);
            if (view.Open is { } open) await Launcher.LaunchUriAsync(new Uri(open));
        }
        catch (LocalDaemonException error)
        {
            _failed[row.Product] = error.Message;
            Show(_rows);
        }
        finally
        {
            _busy = false;
        }
    }

    private void Show(IReadOnlyList<ProductRow> rows)
    {
        _rows = rows;
        Rows.Children.Clear();
        foreach (var row in rows) Rows.Children.Add(Line(row));
        Visibility = Visibility.Visible;
        Wait();
    }

    /// <summary>在等你同意、等你核对的时候，隔两秒看一次。</summary>
    private void Wait()
    {
        if (_rows.Any(row => row.Waiting)) _wait.Start();
        else _wait.Stop();
    }

    private StackPanel Line(ProductRow row)
    {
        var line = new StackPanel { Spacing = 6 };
        AutomationProperties.SetName(line, row.Name);
        var head = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        head.Children.Add(Words(row.Name, "InkText"));
        head.Children.Add(Words(row.State, "NoteText"));
        line.Children.Add(head);
        line.Children.Add(Words(row.Note, "NoteText"));
        if (row.Code is { } code)
        {
            var digits = Words(code.Length == 6 ? $"{code[..3]} {code[3..]}" : code, "InkText");
            digits.FontSize = 28;
            digits.IsTextSelectionEnabled = true;
            line.Children.Add(digits);
        }
        if (_failed.GetValueOrDefault(row.Product, row.Problem ?? "") is { Length: > 0 } problem)
        {
            line.Children.Add(Words(problem, "NoteText"));
        }
        var buttons = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 16 };
        foreach (var item in row.Buttons)
        {
            var button = new Button { Content = item.Label, Style = Look("QuietButton") };
            AutomationProperties.SetName(button, $"{row.Name}：{item.Label}");
            AutomationProperties.SetAutomationId(button, $"product-{row.Product}-{item.Act}");
            button.Click += (_, _) => Press(row, item);
            buttons.Children.Add(button);
        }
        line.Children.Add(buttons);
        return line;
    }

    private static Style Look(string key) => (Style)Application.Current.Resources[key];

    private static TextBlock Words(string text, string look) => new() { Text = text, Style = Look(look) };
}
