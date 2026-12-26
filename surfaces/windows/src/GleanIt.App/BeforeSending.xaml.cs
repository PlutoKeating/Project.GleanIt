namespace GleanIt.App;

using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.System;

/// <summary>
/// 送出去之前：回想时先抹什么、上次送出去的原样、不离开这台机器的词。与管理页「我」里的两段一致。
/// 读不到后台程序时整块不出现。
/// </summary>
public sealed partial class BeforeSending : UserControl
{
    private readonly LocalDaemon _daemon = new(LocalDaemon.DefaultHome);
    private SentView? _view;
    private bool _open;
    private bool _busy;

    public BeforeSending()
    {
        InitializeComponent();
    }

    /// <summary>重新读一遍；窗口每次回到前面时调用。</summary>
    public async void Refresh()
    {
        if (_busy) return;
        try
        {
            var view = await _daemon.SentAsync();
            var terms = await _daemon.PrivateTermsAsync();
            ShowSent(view);
            ShowTerms(terms);
            Visibility = Visibility.Visible;
        }
        catch (LocalDaemonException)
        {
            Visibility = Visibility.Collapsed;
        }
    }

    private static Style Look(string key) => (Style)Application.Current.Resources[key];

    private static Visibility When(bool shown) => shown ? Visibility.Visible : Visibility.Collapsed;

    private void ShowSent(SentView view)
    {
        _view = view;
        ShowOption(HideOption, view.Hide);
        ShowOption(PlainOption, !view.Hide);
        NothingSent.Visibility = When(view.Last is null);
        OpenSent.Visibility = When(view.Last is not null);
        SentText.Visibility = When(view.Last is not null && _open);
        if (view.Last is { } last)
        {
            OpenSent.Content = _open ? "收起" : $"看上次送出去的样子（{LocalDaemon.Ago(last.AtMs, DateTimeOffset.Now)}）";
            SentText.Text = last.Text;
        }
    }

    private static void ShowOption(Button option, bool on)
    {
        option.Style = Look(on ? "SegmentOn" : "SegmentOff");
        AutomationProperties.SetItemStatus(option, on ? "已选" : "");
    }

    private void ShowTerms(IReadOnlyList<string> terms)
    {
        Terms.Children.Clear();
        foreach (var term in terms)
        {
            var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
            row.Children.Add(new TextBlock
            {
                Text = term,
                Style = Look("InkText"),
                VerticalAlignment = VerticalAlignment.Center,
            });
            var drop = new Button { Content = "去掉", Style = Look("QuietButton") };
            AutomationProperties.SetName(drop, $"去掉「{term}」");
            drop.Click += (_, _) => Change(term, keep: false);
            row.Children.Add(drop);
            Terms.Children.Add(row);
        }
    }

    private void OnHide(object sender, RoutedEventArgs e) => SetHide(true);

    private void OnPlain(object sender, RoutedEventArgs e) => SetHide(false);

    private void OnOpenSent(object sender, RoutedEventArgs e)
    {
        _open = !_open;
        if (_view is not null) ShowSent(_view);
    }

    private void OnAdd(object sender, RoutedEventArgs e) => Add();

    private void OnWordKey(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key != VirtualKey.Enter) return;
        e.Handled = true;
        Add();
    }

    private void Add()
    {
        var text = Word.Text.Trim();
        if (text.Length == 0) Said.Text = "写一个词再点。";
        else Change(text, keep: true);
    }

    private void SetHide(bool hide)
    {
        if (_view is null || _view.Hide == hide) return;
        Write("没有改成", async () =>
        {
            ShowSent(await _daemon.SetHideAsync(hide));
            Said.Text = hide ? "以后先抹掉再送。" : "以后照原样送，密码一类仍会抹掉。";
        });
    }

    private void Change(string term, bool keep) =>
        Write(keep ? "没有加上" : "没有去掉", async () =>
        {
            ShowTerms(await _daemon.SetPrivateTermAsync(term, keep));
            if (keep) Word.Text = "";
            Said.Text = keep ? "加上了。" : "去掉了。";
        });

    private async void Write(string failed, Func<Task> work)
    {
        if (_busy) return;
        _busy = true;
        try
        {
            await work();
        }
        catch (LocalDaemonException error)
        {
            Said.Text = $"{failed}：{error.Message}";
        }
        finally
        {
            _busy = false;
        }
    }
}
