// 抹除与还原 v1 的 JavaScript 实现（spec/redaction.md）。
// 没有依赖，只用语言自带的东西：浏览器、Service Worker、Cloudflare Workers、Node 都能直接用。

/** 这份实现的版本，与同目录 package.json 一致。 */
export const VERSION = "1.0.0";
/** 对照表的版本标记。 */
export const TABLE_VERSION = "gleanit.redaction.table.v1";

const HAN = "\\u4e00-\\u9fff";
const NAME_STOPS = "，。的是在今住来和也就从，,";
const ADDRESS_LEADS = "在到于是往去寄";
const KINDS = ["SECRET", "NAME", "EMAIL", "ID", "CARD", "PHONE", "ADDRESS", "IP", "OTHER"];

const NAME_FINDERS = [
  new RegExp(`(?:我叫|我的名字是|我的名字叫|本人姓名)[：:\\s]*([${HAN}]{2,4})`, "g"),
  /(?:[Mm][Yy] [Nn][Aa][Mm][Ee] [Ii][Ss]|[Ii] [Aa][Mm] [Cc][Aa][Ll][Ll][Ee][Dd]) +([A-Z][A-Za-z'-]+(?: [A-Z][A-Za-z'-]+){0,2})/g,
  /(?:\/home\/|\/Users\/|\\Users\\)([A-Za-z0-9._-]{2,32})/g,
];

const digit = (c) => c >= "0" && c <= "9";
const word = (c) => /[A-Za-z0-9_]/.test(c);

function luhn(text) {
  const digits = [...text].filter(digit).map(Number).reverse();
  if (digits.length < 13 || digits.length > 19) return false;
  const sum = digits.reduce((total, d, i) => total + (i % 2 ? (d * 2 > 9 ? d * 2 - 9 : d * 2) : d), 0);
  return sum % 10 === 0;
}
const octets = (text) => text.split(".").every((part) => Number(part) <= 255);

// [类别, 正则, 组, 边界, 核对]。要取的组总在命中的末尾，位置由末尾往回数。
const SECRETS = [
  ["SECRET", /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----/g, 0],
  ["SECRET", /eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}/g, 0, word],
  ["SECRET", /(?:sk|pk|rk|ghp|gho|ghs|ghu|github_pat|glpat|xoxb|xoxp|xoxa|xoxs|AKIA|AIza)[-_]?[A-Za-z0-9_-]{16,}/g, 0, word],
  ["SECRET", /(?:password|passwd|secret|token|api[_ -]?key|密码|口令|密钥)\s*(?:[:=：]|是|为)\s*([!-~]{6,})/gi, 1],
];
const PATTERNS = [
  ["EMAIL", /[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}/g, 0],
  ["ID", /[1-9][0-9]{5}(?:18|19|20)[0-9]{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])[0-9]{3}[0-9Xx]/g, 0, word],
  ["ID", /[0-9]{3}-[0-9]{2}-[0-9]{4}/g, 0, digit],
  ["ID", /[A-CEGHJ-PR-TW-Z]{2} ?[0-9]{2} ?[0-9]{2} ?[0-9]{2} ?[A-D]/g, 0, word],
  ["ID", /(?:护照|通行证|[Pp][Aa][Ss][Ss][Pp][Oo][Rr][Tt])[^A-Za-z0-9]{0,8}(?:[Nn][Uu][Mm][Bb][Ee][Rr] |[Nn][Oo]\.? ?)?([A-Z]{0,2}[0-9]{7,9})/g, 1, word],
  ["CARD", /[0-9](?:[ -]?[0-9]){12,18}/g, 0, digit, luhn],
  ["PHONE", /(?:\+?86[- ]?)?1[3-9][0-9][- ]?[0-9]{4}[- ]?[0-9]{4}/g, 0, digit],
  ["PHONE", /\+[1-9][0-9]{0,2}(?:[ .()-]{0,2}[0-9]){6,12}/g, 0, digit],
  ["PHONE", /\(?[0-9]{3}\)?[-. ][0-9]{3}[-. ][0-9]{4}/g, 0, digit],
  ["PHONE", /0[0-9]{2,3}[- ][0-9]{7,8}/g, 0, digit],
  ["PHONE", /0[0-9]{2,4} [0-9]{3,4} [0-9]{3,4}/g, 0, digit],
  ["ADDRESS", new RegExp(`[${HAN}0-9]{2,30}(?:路|街|道|巷|胡同|弄)[0-9]{1,5}(?:弄|号)(?:[${HAN}0-9A-Za-z-]{0,20}?[0-9]{1,5}(?:室|房|户|单元|号楼|栋|幢))*`, "g"), 0],
  ["ADDRESS", /[0-9]{1,5}[A-Z]? (?:[A-Z][A-Za-z']+ ){1,3}(?:Street|St|Road|Rd|Avenue|Ave|Lane|Ln|Drive|Dr|Boulevard|Blvd|Court|Ct|Square|Sq|Way|Close|Terrace)/g, 0, word],
  ["ADDRESS", /[A-Z]{1,2}[0-9][A-Z0-9]? [0-9][A-Z]{2}/g, 0, word],
  ["IP", /[0-9]{1,3}(?:\.[0-9]{1,3}){3}/g, 0, word, octets],
];
const PLACEHOLDER = /(?:⟦|\[\[?|【)\s*(SECRET|NAME|EMAIL|ID|CARD|PHONE|ADDRESS|IP|OTHER)_([0-9]{1,4})\s*(?:⟧|\]\]?|】)/gi;

const LITERAL = /⟦[A-Z]+_[0-9]+⟧/g;

const isAscii = (text) => /^[\x00-\x7f]*$/.test(text);
const blocked = (text, start, end, bad) =>
  Boolean(bad) && ((start > 0 && bad(text[start - 1])) || (end < text.length && bad(text[end])));
const byCodePoint = (a, b) => {
  const [x, y] = [[...a], [...b]].map((s) => s.map((c) => c.codePointAt(0)));
  for (let i = 0; i < Math.min(x.length, y.length); i += 1) if (x[i] !== y[i]) return x[i] - y[i];
  return x.length - y.length;
};

/** 把占位换成空格。逐个核对数字有没有丢之前先过一遍：占位里的序号不是原文的数字。 */
export const withoutPlaceholders = (text) => text.replace(PLACEHOLDER, " ");

export class Redactor {
  #terms = [];
  #keys = new Map();
  #values = new Map();
  #secrets = new Map();
  #counters = new Map();

  /** `table` 是 `toJSON()` 给出的对照表：换了设备，或结果隔了一阵才取回来时接着用。 */
  constructor(terms = [], table = undefined) {
    this.#add(terms);
    if (table === undefined) return;
    if (table.v !== TABLE_VERSION) throw new Error("unsupported_table");
    for (const [column, stored] of [[this.#values, table.values], [this.#secrets, table.secrets]]) {
      for (const [key, value] of Object.entries(stored)) {
        const at = key.lastIndexOf("_");
        const kind = key.slice(0, at);
        column.set(key, value);
        this.#keys.set(`${kind}\u0000${value}`, key);
        this.#counters.set(kind, Math.max(this.#counters.get(kind) ?? 0, Number(key.slice(at + 1))));
      }
    }
  }

  /** 对照表。里面全是抹掉的原文：只留在本人设备上，或封给本人自己的钥匙之后再存放、传送。 */
  toJSON() {
    return {
      v: TABLE_VERSION,
      values: Object.fromEntries(this.#values),
      secrets: Object.fromEntries(this.#secrets),
    };
  }

  #add(terms) {
    for (const { kind, text } of terms) {
      const clean = text.trim();
      if ([...clean].length >= 2 && !this.#terms.some((t) => t.kind === kind && t.text === clean)) {
        this.#terms.push({ kind, text: clean });
      }
    }
    this.#terms.sort(
      (a, b) =>
        [...b.text].length - [...a.text].length ||
        KINDS.indexOf(a.kind) - KINDS.indexOf(b.kind) ||
        byCodePoint(a.text, b.text),
    );
  }

  redact(text) {
    const names = NAME_FINDERS.flatMap((finder) =>
      [...text.matchAll(finder)].map((m) => {
        const chars = [...m[1]];
        const stop = chars.findIndex((c) => NAME_STOPS.includes(c));
        return { kind: "NAME", text: (stop < 0 ? chars : chars.slice(0, stop)).join("") };
      }),
    );
    this.#add(names);

    const spans = [];
    // 已占的区间按起点排好，互不重叠。
    const claim = (start, end, kind) => {
      if (start >= end) return;
      let low = 0;
      let high = spans.length;
      while (low < high) {
        const middle = (low + high) >> 1;
        if (spans[middle].start < start) low = middle + 1;
        else high = middle;
      }
      if (low > 0 && spans[low - 1].end > start) return;
      if (low < spans.length && spans[low].start < end) return;
      spans.splice(low, 0, { start, end, kind });
    };
    const run = (rules) => {
      for (const [kind, pattern, group, boundary, check] of rules) {
        for (const match of text.matchAll(pattern)) {
          const end = match.index + match[0].length;
          let start = end - match[group].length;
          if (kind === "ADDRESS") {
            const lead = Math.max(...[...ADDRESS_LEADS].map((c) => text.slice(start, end).lastIndexOf(c)));
            if (lead >= 0) start += lead + 1;
          }
          if (blocked(text, start, end, boundary) || (check && !check(text.slice(start, end)))) continue;
          claim(start, end, kind);
        }
      }
    };
    run(SECRETS);
    for (const term of this.#terms) {
      const pattern = new RegExp(term.text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "gi");
      for (const match of text.matchAll(pattern)) {
        const end = match.index + match[0].length;
        if (!blocked(text, match.index, end, isAscii(term.text) ? word : undefined)) claim(match.index, end, term.kind);
      }
    }
    run(PATTERNS);

    const literal = new Set(text.match(LITERAL));
    let out = "";
    let at = 0;
    for (const { start, end, kind } of spans) {
      out += text.slice(at, start) + this.#placeholder(literal, kind, text.slice(start, end));
      at = end;
    }
    return out + text.slice(at);
  }

  #placeholder(literal, kind, value) {
    const slot = `${kind}\u0000${value}`;
    const known = this.#keys.get(slot);
    if (known) return `⟦${known}⟧`;
    let key;
    do {
      const next = (this.#counters.get(kind) ?? 0) + 1;
      this.#counters.set(kind, next);
      key = `${kind}_${next}`;
    } while (literal.has(`⟦${key}⟧`));
    this.#keys.set(slot, key);
    (kind === "SECRET" ? this.#secrets : this.#values).set(key, value);
    return `⟦${key}⟧`;
  }

  /**
   * 把回答里的占位换回原来的内容。凭据默认留着占位；
   * `{ secrets: true }` 只给替用户保管内容的产品、只在本人自己的设备上用。
   */
  restore(text, { secrets = false } = {}) {
    return text.replace(PLACEHOLDER, (whole, kind, number) => {
      const key = `${kind.toUpperCase()}_${number}`;
      return this.#values.get(key) ?? (secrets ? this.#secrets.get(key) : undefined) ?? whole;
    });
  }
}
