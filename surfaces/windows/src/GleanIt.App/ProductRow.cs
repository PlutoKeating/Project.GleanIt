using System.Text.Json;
using System.Text.Json.Nodes;

namespace GleanIt.App;

/// <summary>一个按钮；有 <see cref="Url"/> 的只是打开一个地址，不必告诉后台程序。</summary>
internal sealed record ProductButton(string Act, string Label, string? Url);

/// <summary>能接的一款产品。现状和按钮都由后台程序写好，照着画。</summary>
internal sealed record ProductRow(
    string Product,
    string Name,
    string State,
    string Note,
    string? Code,
    string? Problem,
    IReadOnlyList<ProductButton> Buttons,
    bool Waiting)
{
    /// <summary>按钮逐个比；列表本身默认只比引用。</summary>
    public bool Equals(ProductRow? other) =>
        other is not null
        && (Product, Name, State, Note, Code, Problem, Waiting)
            == (other.Product, other.Name, other.State, other.Note, other.Code, other.Problem, other.Waiting)
        && Buttons.SequenceEqual(other.Buttons);

    public override int GetHashCode() => HashCode.Combine(Product, State, Code);
}

/// <summary><see cref="Open"/> 是刚按下的按钮要在浏览器里打开的地址。</summary>
internal sealed record ProductsView(IReadOnlyList<ProductRow> Products, string? Open);

internal sealed partial class LocalDaemon
{
    public async Task<ProductsView> ProductsAsync() => ReadProducts(await CallAsync("sea_products"));

    public async Task<ProductsView> ProductActAsync(string product, string act) =>
        ReadProducts(await CallAsync("sea_product_act", new JsonObject { ["product"] = product, ["act"] = act }));

    private static ProductsView ReadProducts(JsonElement data) => new(
        [.. data.GetProperty("products").EnumerateArray().Select(row => new ProductRow(
            Need(row, "product"),
            Need(row, "name"),
            Need(row, "state"),
            Need(row, "note"),
            row.GetProperty("code").GetString(),
            row.GetProperty("problem").GetString(),
            [.. row.GetProperty("buttons").EnumerateArray().Select(button => new ProductButton(
                Need(button, "act"), Need(button, "label"), button.GetProperty("url").GetString()))],
            row.GetProperty("waiting").GetBoolean()))],
        data.GetProperty("open").GetString());

    private static string Need(JsonElement data, string key) => data.GetProperty(key).GetString() ?? "";
}
