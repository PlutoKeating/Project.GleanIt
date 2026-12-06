# gleanit-dsh-bundle-linux-x64

`gleanit-dsh-bundle` 在 Linux x64 上按需解析的平台子包。

正常安装时这里只有清单；发布流水线把同一版本的 `glit`（以及它携带的安装核心）
放进包根，作为 `files` 里的 `glit` 一起打包。载荷由发布产线生成，不从仓库提交。

不要脱离主包单独安装。
