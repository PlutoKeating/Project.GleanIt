using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace GleanIt.App;

/// <summary>他回想时送给云端模型的一次，原样。</summary>
internal sealed record Sent(long AtMs, string Text);

/// <summary>送之前抹不抹，以及上一次送出去的样子。</summary>
internal sealed record SentView(bool Hide, Sent? Last);

/// <summary>后台程序没有办成；<see cref="Exception.Message"/> 是给人看的一句话。</summary>
internal sealed class LocalDaemonException(string message) : Exception(message);

/// <summary>本机后台程序的接口。它每次启动都会换端口和令牌，所以每次调用都现读运行文件。</summary>
internal sealed partial class LocalDaemon(string home)
{
    // 本机调用不经系统代理。
    private static readonly HttpClient Http = new(new SocketsHttpHandler { UseProxy = false })
    {
        Timeout = TimeSpan.FromSeconds(8),
    };

    public static string DefaultHome =>
        Environment.GetEnvironmentVariable("GLEANIT_HOME") is { Length: > 0 } explicitHome
            ? explicitHome
            : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "GleanIt");

    public async Task<SentView> SentAsync() => ReadSent(await CallAsync("sea_sent"));

    public async Task<SentView> SetHideAsync(bool hide) =>
        ReadSent(await CallAsync("sea_sent_hide_set", new JsonObject { ["hide"] = hide }));

    public async Task<IReadOnlyList<string>> PrivateTermsAsync() => ReadTerms(await CallAsync("sea_private_terms"));

    /// <summary>加上或去掉一个不离开这台机器的词。</summary>
    public async Task<IReadOnlyList<string>> SetPrivateTermAsync(string text, bool keep) =>
        ReadTerms(await CallAsync("sea_private_term_set", new JsonObject { ["text"] = text, ["keep"] = keep }));

    private static SentView ReadSent(JsonElement data)
    {
        var last = data.GetProperty("last");
        return new SentView(
            data.GetProperty("hide").GetBoolean(),
            last.ValueKind == JsonValueKind.Null
                ? null
                : new Sent(last.GetProperty("at_ms").GetInt64(), last.GetProperty("text").GetString() ?? ""));
    }

    private static List<string> ReadTerms(JsonElement data) =>
        [.. data.GetProperty("terms").EnumerateArray().Select(term => term.GetString() ?? "")];

    private async Task<JsonElement> CallAsync(string method, JsonObject? parameters = null)
    {
        var body = new JsonObject { ["method"] = method };
        if (parameters is not null) body["params"] = parameters;
        JsonElement reply;
        try
        {
            var run = Path.Combine(home, "run");
            using var info = JsonDocument.Parse(await File.ReadAllTextAsync(Path.Combine(run, "daemon.json")));
            var token = (await File.ReadAllTextAsync(Path.Combine(run, "daemon.token"))).Trim();
            using var request = new HttpRequestMessage(
                HttpMethod.Post,
                $"http://{info.RootElement.GetProperty("ipc_http_addr").GetString()}/v1/rpc");
            request.Headers.Add("x-glit-ipc-token", token);
            request.Content = new StringContent(body.ToJsonString(), Encoding.UTF8, "application/json");
            using var response = await Http.SendAsync(request);
            using var answer = JsonDocument.Parse(await response.Content.ReadAsStringAsync());
            reply = answer.RootElement.Clone();
        }
        catch (Exception error) when (
            error is IOException or UnauthorizedAccessException or HttpRequestException or TaskCanceledException or JsonException)
        {
            throw new LocalDaemonException("联系不上本机的后台程序。");
        }

        var data = reply.GetProperty("data");
        if (reply.GetProperty("kind").GetString() != "error") return data;
        var detail = data.GetProperty("detail").GetString();
        throw new LocalDaemonException(string.IsNullOrEmpty(detail)
            ? $"后台程序拒绝了这次请求（{data.GetProperty("code").GetString()}）。"
            : detail);
    }

    /// <summary>离现在多久，写法与管理页一致。</summary>
    public static string Ago(long ms, DateTimeOffset now)
    {
        var then = DateTimeOffset.FromUnixTimeMilliseconds(ms).ToOffset(now.Offset);
        var elapsed = now - then;
        if (elapsed.TotalMinutes < 1) return "刚刚";
        if (elapsed.TotalHours < 1) return $"{(int)elapsed.TotalMinutes} 分钟前";
        return (now.Date - then.Date).Days switch
        {
            <= 0 => $"{(int)elapsed.TotalHours} 小时前",
            1 => "昨天",
            <= 30 and var days => $"{days} 天前",
            _ => then.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture),
        };
    }
}
