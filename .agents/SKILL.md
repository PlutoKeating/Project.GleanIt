---
name: project-constitution
description: 把项目接入统一的 AGENTS.md 规范：已有项目体检并生成项目卡、新项目起骨架、升级 .agents/。用户说「接入规范」「配置 AGENTS.md」「检查目录结构」「起一个新项目」时使用。
---

# 项目规范接入

与全局规范冲突时，以全局规范为准（见 `.agents/AGENTS.md` §4–§5）。

## 先判断模式

```bash
if git rev-parse --show-toplevel >/dev/null 2>&1; then
  cd "$(git rev-parse --show-toplevel)"
fi
test -e .agents && echo exists
ls AGENTS.md 2>/dev/null
```

已有仓库先切到根目录，再判断模式和执行后续步骤。

| 情况 | 走 |
|---|---|
| 已有 `.agents/` | B 体检或 D 升级 |
| 有仓库、没有 `.agents/` | A 接入 |
| 空目录或要新建 | C 起新项目 |

## 安装规范

A、C、D 共用。升级时先删除旧 `.agents/`，再执行：

```bash
git clone https://github.com/PlutoKeating/Project.Projects.git .agents
rm -rf .agents/.git
find .agents -mindepth 1 -maxdepth 1 \
  ! -name AGENTS.md ! -name SKILL.md ! -name playbooks \
  -exec rm -rf -- {} +
```

接入后 `.agents/` 只保留：

```text
AGENTS.md
SKILL.md
playbooks/
```

`.git` 必须删除，否则上层仓库会把它记录成 gitlink。其余文件只在刚克隆的 `.agents/` 内删除，不动项目的其他文件。

## 项目卡

按仓库实际情况填写根目录 `AGENTS.md`。已有项目卡就先读再合并，保留用户内容，并确保第一行是指向 `.agents/AGENTS.md` 的指针；没有就补在第一行。

```markdown
> 全局规范见 `.agents/AGENTS.md`。开工前先读它，再读本文件。

# AGENTS.md — 项目名

## 这个仓库是什么

一句话：解决什么问题、给谁用、典型用例。

## 命令

- 安装：
- 验证：
- 本地运行：

## 目录

| 目录 | 装什么 | 生命周期 |
|---|---|---|
| `docs/` | 架构、决策记录、指南 | 长期 |

## 界面参照（有面向用户的界面时填写）

- 参照产品：
- 参照的理由：

## 最小验证

- 改文档：
- 改代码：
- 合并前全量：

## 长任务状态

- 进度与交接文件位置（默认 `.ralph/`，可提交）：

## 本地硬约束

-

## 谁能授权

- 生产发布：

## 分支与评审

- 默认分支：
- 合并规则：
```

不适用的空节可以省略。目录表必须与实际顶层目录一致。

## 根目录软链

项目卡写好后，在根目录创建：

```bash
ln -s AGENTS.md CLAUDE.md
ln -s AGENTS.md GEMINI.md
```

同名文件已存在时先读取，不覆盖。已经是指向 `AGENTS.md` 的软链就跳过；其他情况告诉用户后再处理。

## A. 已有项目接入

1. 确认在仓库里，且没有 `.agents/`。
2. 执行「安装规范」。
3. 生成或合并项目卡。
4. 创建根目录软链。
5. 提交并验收：

   ```bash
   git add .agents AGENTS.md CLAUDE.md GEMINI.md
   git commit -m "接入项目规范"
   ```

## B. 体检（只看不动）

检查四类问题：

1. 顶层目录是否能回答「装什么、谁往里写、什么时候清空」。
2. 根目录是否只放入口文件：README、AGENTS、CLAUDE/GEMINI 软链、LICENSE、构建清单、`.gitignore`。
3. 项目卡目录表是否与实际目录一致。
4. 是否有 `misc/`、`new/`、`old/`、`temp/`、`backup/`、`archive/`、`其他/` 这类桶目录。

每条写现状和一句建议。不移动、不删除、不新建文件，等用户同意再动手。

## C. 起一个新项目

1. 只问三件事：做什么、给谁用、放在哪个目录。其余按全局规范 §4 自己定。
2. 在目标目录执行 `git init -b main`，再选择骨架：
   - `code`：`src/` `tests/` `scripts/` `docs/` `ops/`
   - `research`：`notes/` `data/` `reports/` `scripts/` `docs/`
   - `bare`：`docs/` `scripts/`
3. 执行「安装规范」。
4. 写项目卡、`README.md`、`.gitignore`。代码项目再写 `docs/ARCHITECTURE.md`。
5. 创建根目录软链。
6. 提交并验收：

   ```bash
   git add -A
   git commit -m "初始化项目骨架并接入规范"
   ```

## D. 升级规范

用户明确要求升级时，重新执行「安装规范」。保留根目录项目卡的用户内容，并按「项目卡」确保第一行包含 `.agents/AGENTS.md` 指针；再按「根目录软链」补齐缺失软链，正确软链跳过，冲突文件按保护规则处理。

旧版如果把 `.agents` 错记成 gitlink，先清掉这条索引记录，再提交升级：

```bash
if git ls-files -s .agents | awk '$1 == "160000" {found=1} END {exit !found}'; then
  git rm --cached .agents
fi
git add -A -- .agents AGENTS.md CLAUDE.md GEMINI.md
git commit -m "升级项目规范"
```

`git rm --cached` 只修改索引，不删除工作区文件。

## 验收

```bash
ls -A .agents | sort
# 只有 AGENTS.md、SKILL.md、playbooks

head -n 1 AGENTS.md   # 必须包含 .agents/AGENTS.md
readlink CLAUDE.md    # AGENTS.md
readlink GEMINI.md    # AGENTS.md

git ls-files -s .agents
# 必须列出 AGENTS.md、SKILL.md 和 playbooks/ 下的普通文件
git ls-files -s .agents | awk '$1 == "160000" {n++} END {print n+0}'
# 必须是 0
git status --short
```

## 硬约束

- 用文件读写和命令完成，不另写脚本。
- 不覆盖已有的 `AGENTS.md`、`CLAUDE.md`、`GEMINI.md`。
- A/C 只裁剪刚克隆的 `.agents/`；D 仅在用户明确要求升级时允许替换旧 `.agents/`。其他项目文件不得删除。
- 目录名只用 `.agents/`。
- clone 失败就停下说明原因，不用本地缓存冒充最新版本。

## 交付

说三句：做了什么、证据在哪、还剩什么。证据给命令输出或目录树。
