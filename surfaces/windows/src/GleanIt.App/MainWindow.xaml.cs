namespace GleanIt.App;

using System.ComponentModel;
using System.Diagnostics;
using Microsoft.UI.Xaml;
using Microsoft.Win32;

/// <summary>最小窗口：说明管理页在哪里、打开它，并管送出去之前抹什么。</summary>
public sealed partial class MainWindow : Window
{
    // Unpackaged WinUI shell: HKCU does not require package identity or elevation.
    private const string PreferenceKey = @"HKEY_CURRENT_USER\Software\GleanIt\Appearance";
    private const string DarkTheme = "dark";
    private const string LightTheme = "light";

    public MainWindow()
    {
        InitializeComponent();
        Title = "GleanIt";
        var saved = ReadTheme();
        ThemeToggle.IsChecked = saved is LightTheme or "morning";
        ApplyTheme();
        if (saved == "morning") SaveTheme(LightTheme);
        Activated += (_, e) =>
        {
            if (e.WindowActivationState == WindowActivationState.Deactivated) return;
            Products.Refresh();
            Sending.Refresh();
        };
    }

    private void ApplyTheme()
    {
        var light = ThemeToggle.IsChecked == true;
        Shell.RequestedTheme = light ? ElementTheme.Light : ElementTheme.Dark;
        SunGlyph.Visibility = light ? Visibility.Collapsed : Visibility.Visible;
        MoonGlyph.Visibility = light ? Visibility.Visible : Visibility.Collapsed;
    }

    private static bool IsPreferenceUnavailable(Exception error) =>
        error is IOException or UnauthorizedAccessException or System.Security.SecurityException;

    private string? ReadTheme()
    {
        try
        {
            return Registry.GetValue(PreferenceKey, "Theme", null) as string;
        }
        catch (Exception error) when (IsPreferenceUnavailable(error))
        {
            StatusText.Text = "无法读取外观偏好，本次使用深色。";
            return null;
        }
    }

    private void SaveTheme(string theme)
    {
        try
        {
            Registry.SetValue(PreferenceKey, "Theme", theme);
        }
        catch (Exception error) when (IsPreferenceUnavailable(error))
        {
            StatusText.Text = "外观已切换，但无法在重启后保留。";
        }
    }

    private void OnThemeClick(object sender, RoutedEventArgs e)
    {
        ApplyTheme();
        SaveTheme(ThemeToggle.IsChecked == true ? LightTheme : DarkTheme);
    }

    private void OnOpenGovernance(object sender, RoutedEventArgs e)
    {
        _ = sender;
        _ = e;
        StatusText.Text = TryRunGlitOpen()
            ? "已请求打开本机管理页。"
            : "没有找到 glit 命令；请在终端运行 glit open。";
    }

    private static bool TryRunGlitOpen()
    {
        try
        {
            var start = new ProcessStartInfo("glit", "open")
            {
                UseShellExecute = false,
                CreateNoWindow = true,
            };
            using var process = Process.Start(start);
            return process is not null;
        }
        catch (Win32Exception)
        {
            return false;
        }
        catch (InvalidOperationException)
        {
            return false;
        }
    }
}
