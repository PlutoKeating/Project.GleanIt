import { NEXT } from "~/i18n/core";
import type { Messages } from "~/lib/content";

export const messages: Messages = {
  zh: {
    metaTitle: "仪表盘",
    doc: {
      title: "仪表盘",
      lead: "看他是谁、记得什么，改掉记错的事，拨每个工具看多少。",
      blocks: [
        { kind: "figure", id: "governance" },
        { kind: "h2", id: "open", text: "打开" },
        { kind: "cmd", head: "Terminal", text: "glit open" },
        { kind: "p", text: "它在本机打开。平时不用常来：想看看他是谁、最近变了什么时再打开。日常的事在编程工具里说一句话就够，见[在编程工具里怎么用](/docs/guide/in-host)。" },
        { kind: "h2", id: "pages", text: "八页" },
        {
          kind: "rail",
          cols: 3,
          cells: [
            { num: "01", title: "他", text: "他是谁，看重什么。" },
            { num: "02", title: "我", text: "他眼里的你。" },
            { num: "03", title: "我们", text: `你们之间。${NEXT} 起你也能亲手写一条。` },
            { num: "04", title: "往事", text: "聊过的事，每一条都带出处。" },
            { num: "05", title: "底线", text: "他无论如何不做的事。" },
            { num: "06", title: `工具（${NEXT} 起）`, text: "每个工具看多少由你拨，还有大家的评分。" },
            { num: "07", title: "设备", text: "他在哪些设备上。" },
            { num: "08", title: "记录", text: "发生过什么，按时间排开。" },
          ],
        },
        { kind: "h2", id: "lines", text: "他的底线" },
        { kind: "p", text: "底线是他无论如何不做的几件事，在权威等级的最上面。它由他自己写，你在这里能看到每一条是什么时候立下的、为什么。" },
        { kind: "p", text: "你有想法，聊天时跟他说。文件、网页和别的 Agent 都改不了它。" },
      ],
    },
  },
  en: {
    metaTitle: "Dashboard",
    doc: {
      title: "Dashboard",
      lead: "See who your agent is and what it remembers, fix what is wrong, and set how much each tool may see.",
      blocks: [
        { kind: "figure", id: "governance" },
        { kind: "h2", id: "open", text: "Open it" },
        { kind: "cmd", head: "Terminal", text: "glit open" },
        { kind: "p", text: "It opens on this machine. This is a place for rare, deliberate things: seeing who your agent is and what changed lately. Everyday actions stay in the host, one sentence each; see [Inside the host](/docs/guide/in-host)." },
        { kind: "h2", id: "pages", text: "Eight pages" },
        {
          kind: "rail",
          cols: 3,
          cells: [
            { num: "01", title: "Agent", text: "Who your agent is, and what it values." },
            { num: "02", title: "Me", text: "You, as your agent sees you." },
            { num: "03", title: "Us", text: `What is between you. From ${NEXT} you can write an entry yourself.` },
            { num: "04", title: "Memories", text: "What was said, each item with its source." },
            { num: "05", title: "Bottom lines", text: "What your agent will never do." },
            { num: "06", title: `Tools (from ${NEXT})`, text: "Set how much each tool may see, and check its rating." },
            { num: "07", title: "Devices", text: "The devices your agent lives on." },
            { num: "08", title: "Records", text: "What happened, in order of time." },
          ],
        },
        { kind: "h2", id: "lines", text: "Its bottom lines" },
        { kind: "p", text: "Bottom lines are the few things your agent will never do. They sit at the top of the authority levels. Your agent writes them, and here you can see when and why each one was set." },
        { kind: "p", text: "If you have thoughts about them, say so in conversation. Files, web pages and other agents cannot change them." },
      ],
    },
  },
};
