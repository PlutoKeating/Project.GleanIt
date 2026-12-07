import type { Messages } from "~/lib/content";

export const messages: Messages = {
  zh: {
    metaTitle: "带走与恢复",
    doc: {
      title: "带走与恢复",
      lead: "他是你的。随时可以整个带走，也可以从带走的那一份恢复。",
      blocks: [
        { kind: "figure", id: "export" },
        { kind: "h2", id: "export", text: "导出" },
        { kind: "cmd", head: "Terminal", text: "glit export ./gleanit.zip" },
        { kind: "p", text: "一次导出得到两样东西。人能直接读的文档，让你不靠任何软件也读得到他；可恢复的密文，让你把他原样带到别处。" },
        { kind: "h2", id: "import", text: "恢复" },
        { kind: "cmd", head: "Terminal", text: "glit import ./gleanit.zip" },
        { kind: "p", text: "从导出的那一份恢复，输入导出时设的口令。恢复之后接上宿主，他就回来了。只恢复进空目录，以同一个身份在新机器上继续。" },
        { kind: "h2", id: "backup", text: "留好这一份" },
        { kind: "p", text: "导出是你唯一的本地退路：根密钥、纪元钥匙与条目钥匙都在包里由口令封存，不经过任何云端服务。云端应急恢复已不再提供，所以请在设备都还在时先导出一份，放在你信得过的地方。" },
        { kind: "h2", id: "bring", text: "把已有的带进来" },
        { kind: "p", text: "笔记、宿主的规则文件、各家的对话导出（只取你自己说的话）、角色卡，都能带进来成为往事。每次一批，可以整批撤回；也可以让一个笔记目录一直流进来，改了接替、删了抹除。" },
        { kind: "cmd", head: "Terminal", text: "glit bring ~/notes\nglit bring --undo <批次>\nglit bring --watch ~/vault" },
        { kind: "p", text: "在 SayIt 里记下的，接上一次就会自动流进来。" },
        { kind: "cmd", head: "Terminal", text: "glit sayit connect" },
      ],
    },
  },
  en: {
    metaTitle: "Export and restore",
    doc: {
      title: "Export and restore",
      lead: "Your agent is yours. Take everything with you at any time, and restore from what you took.",
      blocks: [
        { kind: "figure", id: "export" },
        { kind: "h2", id: "export", text: "Export" },
        { kind: "cmd", head: "Terminal", text: "glit export ./gleanit.zip" },
        { kind: "p", text: "One export yields two things. Documents a person can read, so you can reach your agent without any software; and restorable ciphertext, so you can carry your agent elsewhere exactly as it is." },
        { kind: "h2", id: "import", text: "Restore" },
        { kind: "cmd", head: "Terminal", text: "glit import ./gleanit.zip" },
        { kind: "p", text: "Restore from what you exported, entering the passphrase set at export time. Connect a host afterwards, and your agent is back. It only restores into an empty home, continuing as the same identity on the new machine." },
        { kind: "h2", id: "backup", text: "Keep this copy safe" },
        { kind: "p", text: "An export is your only local fallback: the root key, epoch keys and per-entry keys are sealed in the archive with your passphrase, never through a cloud service. Cloud emergency recovery is no longer offered, so export while your devices are still with you and keep the file somewhere you trust." },
        { kind: "h2", id: "bring", text: "Bring in what you already have" },
        { kind: "p", text: "Notes, your hosts' rule files, chat exports (only what you said) and character cards all come in as memories. Each run is one batch you can take back whole, or you can keep a notes folder flowing in: edits replace, deletions erase." },
        { kind: "cmd", head: "Terminal", text: "glit bring ~/notes\nglit bring --undo <batch>\nglit bring --watch ~/vault" },
        { kind: "p", text: "What you record in SayIt flows in once you connect it." },
        { kind: "cmd", head: "Terminal", text: "glit sayit connect" },
      ],
    },
  },
};
