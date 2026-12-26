using GleanIt.App;
using Xunit;

namespace GleanIt.Local.Tests;

public sealed class LocalDaemonTests
{
    /// <summary>对着一个真的后台程序走一遍：把 GLEANIT_TEST_HOME 指向它的临时家目录。</summary>
    [Fact]
    public async Task TalksToARealDaemon()
    {
        if (Environment.GetEnvironmentVariable("GLEANIT_TEST_HOME") is not { Length: > 0 } home) return;
        var daemon = new LocalDaemon(home);
        var before = await daemon.SentAsync();
        Assert.Equal(!before.Hide, (await daemon.SetHideAsync(!before.Hide)).Hide);
        Assert.Equal(before, await daemon.SetHideAsync(before.Hide));

        var products = await daemon.ProductsAsync();
        Assert.Equal(["jellit", "sayit"], products.Products.Select(row => row.Product));
        Assert.Equal(products.Products, (await daemon.ProductsAsync()).Products);
        await Assert.ThrowsAsync<LocalDaemonException>(() => daemon.ProductActAsync("tasteit", "link"));

        const string word = "合成代号乙";
        Assert.Contains(word, await daemon.SetPrivateTermAsync(word, keep: true));
        Assert.Contains(word, await daemon.PrivateTermsAsync());
        Assert.DoesNotContain(word, await daemon.SetPrivateTermAsync(word, keep: false));
        var refused = await Assert.ThrowsAsync<LocalDaemonException>(
            () => daemon.SetPrivateTermAsync("乙", keep: true));
        Assert.Equal("至少写两个字：单个字会把别的话也抹掉。", refused.Message);
    }

    [Fact]
    public async Task SaysSoWhenNothingIsRunning()
    {
        var error = await Assert.ThrowsAsync<LocalDaemonException>(
            () => new LocalDaemon("/nonexistent").SentAsync());
        Assert.Equal("联系不上本机的后台程序。", error.Message);
    }

    [Theory]
    [InlineData(10, "刚刚")]
    [InlineData(300, "5 分钟前")]
    [InlineData(3 * 3600, "3 小时前")]
    [InlineData(9 * 3600, "昨天")]
    [InlineData(5 * 86400, "5 天前")]
    [InlineData(60 * 86400, "2026-11-16")]
    public void WritesTimeLikeTheConsole(int secondsAgo, string expected)
    {
        var now = DateTimeOffset.FromUnixTimeSeconds(1_800_000_000);
        Assert.Equal(expected, LocalDaemon.Ago(now.AddSeconds(-secondsAgo).ToUnixTimeMilliseconds(), now));
    }
}
