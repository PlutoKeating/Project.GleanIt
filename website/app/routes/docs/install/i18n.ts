import { GITHUB_URL, INSTALL_COMMAND } from "~/i18n/core";
import type { Messages } from "~/lib/content";

const DSH = "dsh plugin --profile web add gleanit-dsh-bundle";
const BUILD = `git clone ${GITHUB_URL}\ncd Project.GleanIt\ncargo build -p gleanit-daemon --release`;

export const messages: Messages = {
  zh: {
    metaTitle: "安装",
    doc: {
      title: "安装",
      lead: "在 Linux 上选版本、安装，再确认你常用的 AI 工具已接入。你仍在原来的工具里对话。",
      blocks: [
        { kind: "h2", id: "run", step: 1, text: "选择版本并安装" },
        {
          kind: "p",
          text: "默认命令安装 stable；它不一定是最新发布。各频道的实际版本和可用安装包以[下载页](/download)为准。要试 preview，请用对应命令。",
        },
        { kind: "cmd", label: "Linux · stable：", head: "Terminal", text: INSTALL_COMMAND },
        { kind: "cmd", label: "Linux · preview：", head: "Terminal", text: `${INSTALL_COMMAND} -s -- --channel preview` },
        {
          kind: "p",
          text: "Linux 安装器自动识别 x64 或 arm64，先验证签名和文件内容再安装。Windows 用户到[下载页](/download)选择实际可用的安装包；安装器暂未做 Authenticode 签名，SmartScreen 可能提示。",
        },
        {
          kind: "p",
          text: "从 2.1.9 升级且旧 home 带旧 Hub 身份时，2.2.0 目前可能因缺少本地签名成员日志而拒绝启动。先保留旧 home，不要删除；按[多设备](/docs/guide/devices)重新配对，或等待一次性迁移说明。",
        },
        {
          kind: "p",
          text: "已经在用 DeepSeek Harness，也可以在 dsh 里装适配包。完整运行时会在后台验签、下载并登记：",
        },
        { kind: "cmd", label: "DeepSeek Harness（桌面版把 web 换成 desktop）：", head: "Terminal", text: DSH },
        { kind: "h2", id: "connect", step: 2, text: "检查后台服务" },
        {
          kind: "p",
          text: "安装器会尝试配置后台服务与工具接入，请先看终端里的安装结果。需要手动启动时运行下面的命令；不能仅凭安装结束就判断自启或所有工具接入成功。",
        },
        { kind: "cmd", label: "启动本机后台服务：", head: "Terminal", text: "glit up" },
        {
          kind: "p",
          text: "支持托盘的桌面环境中，可从 GleanIt 的琥珀圆形图标查看状态。没有托盘时，也可以运行 `glit open` 打开本机管理页面。",
        },
        {
          kind: "table",
          head: ["托盘里的动作", "做什么"],
          rows: [
            ["状态", "显示守护进程正在运行还是未运行"],
            ["打开仪表盘", "打开本机的仪表盘，只看和签"],
            ["启动 / 停止守护进程", "按当前状态执行对应动作"],
            ["退出托盘", "只关闭托盘图标，守护进程继续运行"],
          ],
        },
        { kind: "h2", id: "open", step: 3, text: "接入常用工具并试一条记忆" },
        { kind: "p", text: "运行 `glit connect` 接入本机已有的 Claude Code、Codex、OpenCode 等工具，再按[接入指南](/docs/start/connect)完成各工具的信任或重启步骤。说“记住：回答先给结论”，新开会话询问这个偏好，确认它能被读到。" },
        { kind: "h2", id: "platforms", text: "平台" },
        {
          kind: "table",
          head: ["平台", "现状"],
          rows: [
            ["Linux x64", "按下载页选择已发布的安装包；安装后确认后台运行与记忆读写，自动 systemd 自启与工具接入需在本机检查"],
            ["Linux arm64", "按下载页查看是否有签名安装包；CI 发布不等于已在你的设备上验证"],
            ["Windows x64 · arm64", "以下载页实际包为准；本轮未验证，安装器未做 Authenticode 签名"],
            ["macOS", "目前只有源码构建，没有发布的完整运行时"],
          ],
        },
        { kind: "h2", id: "source", text: "从源码构建" },
        { kind: "p", text: "从源码构建需要 Rust 工具链。产物里包含命令行、守护进程与托盘。" },
        { kind: "cmd", head: "Terminal", text: BUILD },
        { kind: "h2", id: "what", text: "安装器做了什么" },
        { kind: "figure", id: "installer" },
        {
          kind: "p",
          text: "下载内容须通过签名与完整性检查才安装。之后安装器尝试登记服务与接入工具；请查看各步骤的实际结果，工具接入还可能需要你确认信任。",
        },
        { kind: "h2", id: "upgrade", text: "升级与卸载" },
        { kind: "p", text: "升级：再运行所选频道的安装命令，或在 Windows 上双击新版本的 Setup.exe。升级保留你的记忆数据。" },
        { kind: "p", text: "卸载会移除程序、守护进程与托盘的自启，并撤下宿主接入；数据目录默认保留。" },
        { kind: "cmd", label: "卸载（数据保留）：", head: "Terminal", text: `${INSTALL_COMMAND} -s -- --uninstall` },
        { kind: "cmd", label: "连同数据一起移除：", head: "Terminal", text: `${INSTALL_COMMAND} -s -- --uninstall --purge` },
      ],
    },
  },
  en: {
    metaTitle: "Install",
    doc: {
      title: "Install",
      lead: "Choose a release, install on Linux, then check that your usual AI tool is connected. Keep chatting in that tool.",
      blocks: [
        { kind: "h2", id: "run", step: 1, text: "Choose a release and install" },
        {
          kind: "p",
          text: "The default command installs stable, which may not be the newest release. Check the [download page](/download) for each channel's current version and available packages. Use the preview command to try that channel.",
        },
        { kind: "cmd", label: "Linux · stable:", head: "Terminal", text: INSTALL_COMMAND },
        { kind: "cmd", label: "Linux · preview:", head: "Terminal", text: `${INSTALL_COMMAND} -s -- --channel preview` },
        {
          kind: "p",
          text: "The Linux installer detects x64 or arm64 and checks the signature and file contents before installing. On Windows, choose an available package on the [download page](/download). The Windows installer is not yet Authenticode-signed, so SmartScreen may warn.",
        },
        {
          kind: "p",
          text: "When upgrading from 2.1.9 with a home that still carries the old Hub identity, 2.2.0 may refuse to start because the local signed membership log is missing. Keep the old home, do not delete it; re-pair as described in [More devices](/docs/guide/devices), or wait for the one-time migration note.",
        },
        {
          kind: "p",
          text: "If you already use DeepSeek Harness, you can install the bundle inside dsh. The full runtime is verified, downloaded and registered in the background:",
        },
        { kind: "cmd", label: "DeepSeek Harness (use desktop instead of web for the desktop app):", head: "Terminal", text: DSH },
        { kind: "h2", id: "connect", step: 2, text: "Check the background service" },
        {
          kind: "p",
          text: "The installer attempts to set up the background service and tool connections. Read the installation results in your terminal. Use the command below to start the service manually if needed; installation alone does not confirm autostart or every tool connection.",
        },
        { kind: "cmd", label: "Start the local background service:", head: "Terminal", text: "glit up" },
        {
          kind: "p",
          text: "On desktops with tray support, use GleanIt's amber circular icon to check status. Without a tray, run `glit open` to open the local management page.",
        },
        {
          kind: "table",
          head: ["Tray action", "What it does"],
          rows: [
            ["Status", "shows whether the daemon is running"],
            ["Open dashboard", "opens the local dashboard, for looking and signing"],
            ["Start / stop the daemon", "runs the action that matches the current state"],
            ["Quit tray", "closes only the tray icon; the daemon keeps running"],
          ],
        },
        { kind: "h2", id: "open", step: 3, text: "Connect your tool and try a memory" },
        { kind: "p", text: "Run `glit connect` for installed tools such as Claude Code, Codex and OpenCode. Follow the [connection guide](/docs/start/connect) for any trust or restart steps. Say “Remember: lead with the conclusion”, then ask about that preference in a new session to check it can be recalled." },
        { kind: "h2", id: "platforms", text: "Platforms" },
        {
          kind: "table",
          head: ["Platform", "Today"],
          rows: [
            ["Linux x64", "choose a published package on the download page; after installation, check background operation and memory reads and writes, plus automatic systemd startup and tool connections on your machine"],
            ["Linux arm64", "check the download page for a signed package; publication by CI does not mean it has been verified on your device"],
            ["Windows x64 · arm64", "check the download page for available packages; not tested in this round, installer not Authenticode-signed"],
            ["macOS", "source build only for now; no full runtime has been published"],
          ],
        },
        { kind: "h2", id: "source", text: "Build from source" },
        { kind: "p", text: "Building from source needs the Rust toolchain. It produces the command line, the daemon and the tray." },
        { kind: "cmd", head: "Terminal", text: BUILD },
        { kind: "h2", id: "what", text: "What the installer does" },
        { kind: "figure", id: "installer" },
        {
          kind: "p",
          text: "Downloads must pass signature and integrity checks before installation. The installer then attempts to register the service and connect tools. Check the actual result of each step; tool connections may still require your trust confirmation.",
        },
        { kind: "h2", id: "upgrade", text: "Upgrade and uninstall" },
        { kind: "p", text: "To upgrade, rerun the command for your chosen channel or double-click the newer Setup.exe on Windows. Your memory data is kept." },
        { kind: "p", text: "Uninstall removes the program, the daemon and tray autostart, and the connection to your hosts. The data directory is kept by default." },
        { kind: "cmd", label: "Uninstall (data kept):", head: "Terminal", text: `${INSTALL_COMMAND} -s -- --uninstall` },
        { kind: "cmd", label: "Remove the data as well:", head: "Terminal", text: `${INSTALL_COMMAND} -s -- --uninstall --purge` },
      ],
    },
  },
};
