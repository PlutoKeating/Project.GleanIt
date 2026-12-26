// 抹除与还原 v1 的 JavaScript 实现（spec/redaction.md）。
// 没有依赖，只用语言自带的东西：浏览器、Service Worker、Cloudflare Workers、Node 都能直接用。

/** 这份实现的版本，与同目录 package.json 一致。 */
export const VERSION = "1.1.1";
/** 对照表的版本标记。 */
export const TABLE_VERSION = "gleanit.redaction.table.v1";

const KINDS = ["SECRET", "NAME", "EMAIL", "ID", "CARD", "PHONE", "ADDRESS", "IP", "OTHER"];

// 词表与规则表同 crates/gleanit-redact/src/rules.rs 逐条对应，改一处要改两处。
const ADDRESS_LEADS = /让胡路|从化|离石|住宅|看丹|(路过|经过|穿过|看房?|见面|碰面|集合|出发|[我你他她们]家|[在到于是往去寄住送址的从离搬租找给把被让陪跟了我你他她们])/g;
const ADDRESS_BEFORE = /^(?:(?:上|下|这|本)?个?(?:周|星期|礼拜)[一二三四五六日天末]|[上下]个?(?:周|月)|月[底初]|[今明昨前后][天晚早年]|早上|上午|中午|下午|傍晚|晚上|夜里|凌晨|刚才|刚刚|现在|以后|之前|平时|每天|每周|[0-9]{1,2}月(?:[0-9]{1,2}[日号])?|(?:[0-9]{1,2}|[一二两三四五六七八九十]{1,3})点(?:半|钟|[0-9]{1,2}分?)?|约|见|看|帮|请)/;
const ADDRESS_WHOLE = /(?:路|街|道|巷|胡同|弄|小区|花园|公寓|家园|新村|苑|大厦|校区|宿舍|公馆|山庄|村) ?[0-9A-Za-z].*(?:弄|号|室|房|户|单元|栋|幢|座|层|楼|期|[0-9])/;
const ROAD_NAME = /^[东南西北中]?[一二三四五0-9]?(?:路|街|大街|道|大道|巷)/;
const REGIONS = "北京 上海 天津 重庆 河北 山西 辽宁 吉林 黑龙江 江苏 浙江 安徽 福建 江西 山东 河南 湖北 湖南 广东 海南 四川 贵州 云南 陕西 甘肃 青海 台湾 内蒙古 广西 西藏 宁夏 新疆 香港 澳门 石家庄 太原 沈阳 大连 长春 哈尔滨 南京 苏州 无锡 常州 南通 徐州 扬州 杭州 宁波 温州 嘉兴 绍兴 金华 合肥 福州 厦门 泉州 南昌 济南 青岛 烟台 郑州 洛阳 武汉 长沙 广州 深圳 珠海 佛山 东莞 惠州 中山 南宁 桂林 海口 三亚 成都 贵阳 昆明 西安 兰州 西宁 银川 乌鲁木齐".split(" ");
const NAME_STOPS = "的是在今住来和也就从了吗呢吧啊呀不很说给跟与及或把被让这那你我他她它个";
const NAME_FOLLOWS = (
  "明天,昨天,后天,前天,现在,刚刚,刚才,正在,目前,以前,已经,一直,去年,明年,本人,同学,老师,先生,女士,经理,电话,手机,身份,邮箱,微信,地址,看过,看看"
).split(",");
const SURNAMES = "王李张刘陈杨黄赵吴周徐孙马朱胡郭何高林罗郑梁谢宋唐许韩冯邓曹彭曾肖田董袁潘于蒋蔡余杜叶程苏魏吕丁任沈姚卢姜崔钟谭陆汪范金石廖贾夏韦付方白邹孟熊秦邱江尹薛闫段雷侯龙史陶黎贺顾毛郝龚邵万钱严覃武戴莫孔向汤温康施文牛樊葛邢安齐易乔伍庞颜倪庄聂章鲁岳翟殷詹申欧耿关兰焦俞左柳甘祝包宁尚符舒阮柯纪梅童凌毕单季裴霍涂成苗谷盛曲翁冉骆蓝路游辛靳管柴蒙鲍华喻祁蒲房滕屈饶解牟艾尤阳时穆农司卓古吉缪简车项连芦麦褚娄窦戚岑景党宫费卜冷晏席卫米柏宗瞿桂全佟应臧闵苟邬边卞姬师和仇栾隋商刁沙荣巫寇桑郎甄丛仲虞敖巩明佘池查麻苑迟邝";
const DOUBLE_SURNAMES = (
  "欧阳,司马,上官,诸葛,东方,皇甫,尉迟,公孙,慕容,令狐,司徒,夏侯,宇文,长孙,南宫,端木,独孤,百里"
).split(",");
const NOT_NAMES = (
  "周末,周一,周二,周三,周四,周五,周六,周日,高中,高兴,高级,高手,高管,高三,高二,高一,方便,方案,江苏,江西,江南,安徽,安全,安排,安静,白天,白领,马上,马来,全部," +
  "全职,全都,常常,温州,温柔,金融,金牛,黄牛,石家,单身,单独,单亲,应该,应届,万一,成都,成年,成员,华为,华人,华东,华南,项目,时候,时间,路人,路过,连续,连夜,甘肃," +
  "明天,明白,左撇,左右,商人,商家,商务,于是,文科,文员,文盲,严重,严格,牛年,龙年,古代,管理,管家,关于,关注,关键,夏天,任何,任务,童年,党员,解决,凌晨,谷歌,阳性," +
  "农民,申请,房东,房产,司机,胡说,包括,包工,宁波,宁夏,程序,广东,向来,何时,何必,米其,麦当,易怒,于心,未知,未填,匿名,不详,必填,如下,隐去,保密"
).split(",");
const CALLED_OTHERS = "他她它你您了不过车醒停救谁什这那";
const CALLED_THINGS = (
  "外卖,滴滴,快递,大家,服务,保安,妈妈,爸爸,朋友,同事,客服,孩子,老婆,老公,代驾,跑腿,美团,师傅,一声,一下,一辆"
).split(",");
const NOT_NICKNAMES = (
  "小心,小声,老实,老是,小看"
).split(",");
const GENERIC_USERS = (
  "root,user,users,admin,administrator,ubuntu,debian,fedora,runner,home,guest,git,app,node," +
  "www,web,dev,test,work,data,docker,deploy,jenkins,vagrant,ec2-user,postgres,shared,public," +
  "default,all,me,you,username,name,vscode,builder,linuxbrew"
).split(",");
const NOT_ENGLISH_NAMES = (
  "not,the,a,an,on,in,so,very,spelled,pronounced,below,above,american,british,chinese,english," +
  "german,french,japanese,korean,indian,canadian,australian,italian,spanish,russian,dutch," +
  "european,asian,african,vice,chief,head,senior,junior,team,product,project,software,monday," +
  "tuesday,wednesday,thursday,friday,saturday,sunday,ok,okay,sorry,sure,using,going,trying," +
  "running,working"
).split(",");
const ENGLISH_FOLLOWS = (
  "and,i,from,but,so,the,what,not,is,or,with,at,in,on,can,please,my,we,if,by,for"
).split(",");
const NOT_ROADS = (
  "知道,报道,渠道,频道,通道,管道,轨道,味道,难道,赛道,思路,线路,电路,链路,一路,走路,回路,套路,迷路,半路,铁路,隧道,公道,跑道,一道,几道,这道,那道,每道"
).split(",");
const NOT_SECRETS = (
  "required,optional,string,number,boolean,undefined,null,none,true,false,invalid,incorrect," +
  "expired,missing,hidden,redacted,changeme,function,object,default,enabled,disabled"
).split(",");
const NOT_MAIL_ENDINGS = (
  "png,jpg,jpeg,gif,svg,webp,css,js,ts,tsx,json,pdf,mp4,local,internal"
).split(",");

const free = () => false;
const digit = (c) => c >= "0" && c <= "9";
const word = (c) => /[A-Za-z0-9_]/.test(c);

/** 规则写法与 Rust 那份逐字相同；这里只展开 `(?i:…)` 与 `\x{…}`。 */
function compile(pattern) {
  let out = "";
  let depth = 0;
  let foldedUntil = 0;
  let inClass = false;
  for (let i = 0; i < pattern.length; i += 1) {
    const c = pattern[i];
    if (c === "\\") {
      const code = /^\\x\{([0-9a-f]+)\}/.exec(pattern.slice(i));
      out += code ? `\\u${code[1]}` : c + pattern[i + 1];
      i += code ? code[0].length - 1 : 1;
      continue;
    }
    if (inClass) {
      inClass = c !== "]";
    } else if (c === "[") {
      inClass = true;
    } else if (c === "(") {
      depth += 1;
      if (pattern.startsWith("(?i:", i)) {
        foldedUntil = depth;
        out += "(?:";
        i += 3;
        continue;
      }
    } else if (c === ")") {
      if (depth === foldedUntil) foldedUntil = 0;
      depth -= 1;
    } else if (foldedUntil && /[A-Za-z]/.test(c)) {
      out += `[${c.toLowerCase()}${c.toUpperCase()}]`;
      continue;
    }
    out += c;
  }
  return new RegExp(out, "g");
}
/** 类别、写法、取第几组、前后不能紧挨什么、核对。 */
const rule = (kind, pattern, group, boundary, check) => ({ kind, pattern: compile(pattern), source: pattern, group, boundary, check });

// 核对：给命中与前后文，返回留下多长；0 表示不算。
const whole = ({ value }) => value.length;
const keepIf = (found, good) => (good ? found.value.length : 0);
const digitsOf = (text) => [...text].filter(digit).join("");
const startsWithAny = (text, words) => words.some((w) => text.startsWith(w));

function stops({ value, after }, inside) {
  const ends = [];
  if (!(after && inside(after[0]))) ends.push(value.length);
  for (let i = value.length - 1; i >= 0; i -= 1) if (!inside(value[i])) ends.push(i);
  return ends;
}
function luhn(text) {
  const digits = [...digitsOf(text)].map(Number).reverse();
  if (digits.length < 13 || digits.length > 19) return false;
  return digits.reduce((total, d, i) => total + (i % 2 ? (d * 2 > 9 ? d * 2 - 9 : d * 2) : d), 0) % 10 === 0;
}
// 银联卡 62 开头、16 到 19 位，不是每家都按 Luhn 校验。
const card = (found) =>
  stops(found, digit).find(
    (end) =>
      (found.value.startsWith("62") && digitsOf(found.value.slice(0, end)).length >= 16) || luhn(found.value.slice(0, end)),
  ) ?? 0;
function ibanOk(text) {
  const compact = text.replaceAll(" ", "");
  if (compact.length < 15 || compact.length > 34) return false;
  let rest = 0;
  for (const c of compact.slice(4) + compact.slice(0, 4)) {
    const value = Number.parseInt(c, 36);
    rest = (rest * (value > 9 ? 100 : 10) + value) % 97;
  }
  return rest === 1;
}
const alnum = (c) => /[A-Za-z0-9]/.test(c);
const iban = (found) => stops(found, alnum).find((end) => ibanOk(found.value.slice(0, end))) ?? 0;

function citizen(digits, dateAt) {
  const number = (at) => Number(digits.slice(at, at + 2));
  const inside = (n, low, high) => n >= low && n <= high;
  const place = number(0);
  return (
    [[11, 15], [21, 23], [31, 37], [41, 46], [50, 54], [61, 65], [71, 71], [81, 82]].some(([a, b]) => inside(place, a, b)) &&
    inside(number(dateAt), 1, 12) &&
    inside(number(dateAt + 2), 1, 31)
  );
}
function id18(found) {
  const compact = found.value.replace(/[^A-Za-z0-9]/g, "");
  const breaks = found.value.split(/[ \-\n]/).length - 1;
  return keepIf(found, breaks <= 3 && ["18", "19", "20"].includes(compact.slice(6, 8)) && citizen(compact, 10));
}
const id15 = (found) => keepIf(found, citizen(found.value, 8));
function mobile(found) {
  let body = found.value;
  if (digitsOf(body).length > 11) {
    body = body.replace(/^[+0]+/, "");
    if (!body.startsWith("86")) return 0;
    body = body.slice(2).replace(/^[ \-\r\n]+/, "");
  }
  const groups = body.split(/[ \-\n]/).map((part) => part.replace(/\r+$/, "").length);
  const usual = ["11", "3,8", "7,4", "3,4,4"].includes(groups.join(","));
  return keepIf(found, usual || (groups.length === 2 && body.includes("\n")));
}
function toldPhone(found) {
  const count = digitsOf(found.value).length;
  return keepIf(found, count >= 7 && count <= 12 && !/^(?:19|20)..-/.test(found.value));
}
const plate = (found) => keepIf(found, digitsOf(found.value).length >= 2);
const withDigit = (found) => keepIf(found, /[0-9]/.test(found.value));
const handle = (found) => keepIf(found, /[0-9_]/.test(found.value));

function secretValue({ before, value: all }) {
  const last = before.slice(-1);
  const value = last && "\"'\x60".includes(last) ? all.split(last)[0] : all.replace(/[,.;)\]}"'\x60]+$/, "");
  const lower = value.toLowerCase();
  const bare = lower.replace(/[^a-z0-9]+$/, "");
  const placeholder = startsWithAny(lower, ["$", "<", "{", "process.", "os.", "env.", "import."]);
  return value.length >= 4 && !NOT_SECRETS.includes(bare) && !placeholder ? value.length : 0;
}
function secretLoose(found) {
  const end = secretValue(found);
  return /[0-9]/.test(found.value.slice(0, end)) ? end : 0;
}
function mail(found) {
  const lower = found.value.toLowerCase();
  return keepIf(found, !NOT_MAIL_ENDINGS.includes(lower.split(".").pop()) && !lower.startsWith("git@"));
}
function publicIp(found) {
  const parts = found.value.split(".").map(Number);
  const [a, b] = parts;
  const nobody =
    [0, 10, 127, 255].includes(a) || (a === 192 && b === 168) || (a === 169 && b === 254) || (a === 172 && b >= 16 && b <= 31);
  const version = /(?:版本|版本号|version|ver|release)$/.test(found.before.trimEnd().toLowerCase());
  return keepIf(found, parts.every((part) => part <= 255) && !nobody && !version);
}
const postcode = (found) => keepIf(found, !/(?:GB|TB|ND|RD|ST|TH)$/.test(found.value));
const chineseAddress = (found) =>
  keepIf(found, !NOT_ROADS.some((w) => found.value.split(w).slice(1).some((rest) => /^ *[0-9]/.test(rest))));

/** 规则找到的一段里，住址本身从哪里到哪里。 */
function addressSpan(found) {
  let start = 0;
  let end = found.length;
  for (const lead of found.matchAll(ADDRESS_LEADS)) {
    if (!lead[1]) continue;
    const whole = ADDRESS_WHOLE.exec(found.slice(start, lead.index));
    if (whole) {
      end = start + whole.index + whole[0].length;
      break;
    }
    start = lead.index + lead[0].length;
  }
  for (let word; (word = ADDRESS_BEFORE.exec(found.slice(start, end))); ) start += word[0].length;
  const address = found.slice(start, end);
  const [at, name] = REGIONS.map((region) => [address.indexOf(region), region])
    .filter(([index]) => index >= 0)
    .sort((a, b) => a[0] - b[0] || a[1].length - b[1].length)[0] ?? [0, ""];
  if (name && !/[省市区县镇乡]/.test(address.slice(0, at)) && !ROAD_NAME.test(address.slice(at + name.length))) start += at;
  return [start, end];
}

const isHan = (c) => c >= "\u4e00" && c <= "\u9fff";
const surnameChars = (name) => (startsWithAny(name, DOUBLE_SURNAMES) ? 2 : Number(name !== "" && SURNAMES.includes(name[0])));
/** 名字到哪里为止，以及是不是被后面的字截断的。 */
function chineseName(name) {
  const limit = [Infinity, 3, 4][surnameChars(name)];
  for (let i = 2; i < name.length; i += 1) {
    if (i >= limit || NAME_STOPS.includes(name[i]) || NAME_FOLLOWS.some((w) => name.startsWith(w, i))) return [i, i < limit];
  }
  return [name.length, false];
}
const toldName = ({ value }) => (startsWithAny(value, NOT_NAMES) ? 0 : chineseName(value)[0]);
const calledName = ({ value }) =>
  CALLED_OTHERS.includes(value[0]) || startsWithAny(value, CALLED_THINGS) ? 0 : chineseName(value)[0];
function iAmName({ value, after }) {
  if (surnameChars(value) === 0 || startsWithAny(value, NOT_NAMES)) return 0;
  const [end, cut] = chineseName(value);
  return cut || (end === value.length && !(after && isHan(after[0]))) ? end : 0;
}
const nickname = (found) => keepIf(found, !NOT_NICKNAMES.includes(found.value));

function englishName({ value }) {
  let end = 0;
  let lower = false;
  for (const [index, part] of value.split(" ").entries()) {
    const small = /^[a-z]/.test(part);
    const known = part.toLowerCase();
    if (index === 0) {
      if (NOT_ENGLISH_NAMES.includes(known) || ENGLISH_FOLLOWS.includes(known)) return 0;
      lower = small;
      end = part.length;
    } else if (small === lower && !ENGLISH_FOLLOWS.includes(known) && !(lower && index > 1)) {
      end += 1 + part.length;
    } else {
      break;
    }
  }
  return end;
}
function iAmEnglish(found) {
  const paused = found.after === "" || /^(?:[,.!]| from | and )/.test(found.after);
  return keepIf(
    found,
    !NOT_ENGLISH_NAMES.includes(found.value.split(" ")[0].toLowerCase()) && (found.value.includes(" ") || paused),
  );
}
const speaking = (found) => keepIf(found, /^,* (?:speaking|here|from|calling)/.test(found.after));

/** 这台机器上的用户名认不认得出是谁。 */
export const isGenericUser = (name) => [...name].length < 3 || GENERIC_USERS.includes(name.toLowerCase());
function homeUser({ value }) {
  const name = value.replace(/[.-]+$/, "");
  return isGenericUser(name) ? 0 : name.length;
}

const NAME_FINDERS = [
  rule("NAME", String.raw`(?:我的名字是|我的名字叫|我的真名是|我的真名叫|我本名叫?|我大名叫?|本人姓名|姓名|收件人|收货人|联系人|户名)[：:是\s]*([\x{4e00}-\x{9fff}]{2,4})`, 1, free, toldName),
  rule("NAME", String.raw`我叫(?:做|作)?[：:\s]*([\x{4e00}-\x{9fff}]{2,4})`, 1, free, calledName),
  rule("NAME", String.raw`(?:我是|我就是|本人)[：:\s]*([\x{4e00}-\x{9fff}]{2,4})`, 1, free, iAmName),
  rule("NAME", String.raw`叫我([小老阿][\x{4e00}-\x{9fff}])`, 1, free, nickname),
  rule("NAME", String.raw`(?i:my (?:full |real )?name(?: is|'s|’s)|i am called|please call me) +([A-Za-z][A-Za-z'’-]+(?: [A-Za-z][A-Za-z'’-]+){0,2})`, 1, free, englishName),
  rule("NAME", String.raw`(?:I'm|I’m|I am) +([A-Z][A-Za-z'’-]+(?: [A-Z][A-Za-z'’-]+){0,2})`, 1, free, iAmEnglish),
  rule("NAME", String.raw`(?i:this is) +([A-Z][A-Za-z'’-]+(?: [A-Z][A-Za-z'’-]+){0,2})`, 1, free, speaking),
  rule("NAME", String.raw`(?i:name|recipient|contact|attn|ship to|signed)\s*[:,] *([A-Z][A-Za-z'’-]+(?: [A-Z][A-Za-z'’-]+){1,2})`, 1, free, whole),
  rule("NAME", String.raw`(?i:regards|sincerely|cheers|yours|best|thanks),?[ ]*\r?\n+[ ]*([A-Z][A-Za-z'’-]+(?: [A-Z][A-Za-z'’-]+){1,2})`, 1, free, whole),
  rule("NAME", String.raw`(?:/home/|/Users/|\\Users\\)([A-Za-z0-9._-]{2,32})`, 1, free, homeUser),
];

const SECRETS = [
  rule("SECRET", String.raw`-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)`, 0, free, whole),
  rule("SECRET", String.raw`eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}`, 0, word, whole),
  rule("SECRET", String.raw`(?:sk|pk|rk|ghp|gho|ghs|ghu|github_pat|glpat|xoxb|xoxp|xoxa|xoxs|npm|hf|shpat|pypi|AKIA|AIza)[-_]?[A-Za-z0-9_-]{16,}`, 0, word, withDigit),
  rule("SECRET", String.raw`[A-Za-z]_(?i:pass|key)["'\x60]?\s*[:=]\s*["'\x60]?([!-~]{4,})`, 1, free, secretValue),
  rule("SECRET", String.raw`(?i:bearer|basic) +([A-Za-z0-9._~+/=-]{16,})`, 1, free, withDigit),
  rule("SECRET", String.raw`://[^\s:/@]+:([^\s@/]+)(@)`, 1, free, whole),
  rule("SECRET", String.raw`(?i:password|passwd|passphrase|passcode|pwd|secret|token|api[_ -]?key|access[_ -]?key|密码|口令|密钥)[A-Za-z_-]{0,20}["'\x60]?\s*(?:[:=：]|=>|是|为)\s*["'\x60]?([!-~]{4,})`, 1, free, secretValue),
  rule("SECRET", String.raw`(?i:password|passphrase|passcode|token|secret|api key)(?i: is| was)? +([!-~]{4,})`, 1, free, secretLoose),
  rule("SECRET", String.raw`(?:密码|口令)[^!-~，。；！？\n]{0,4}([!-~]{4,})`, 1, free, secretLoose),
  rule("SECRET", String.raw`(?i:验证码|动态码|取件码|verification code|one-time code|security code)[^0-9A-Za-z，。；\n]{0,4}(?i:is )?([0-9]{4,8})`, 1, digit, whole),
];

const PATTERNS = [
  rule("EMAIL", String.raw`[A-Za-z0-9._%+-]+@(?:\r?\n)?[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}`, 0, free, mail),
  rule("EMAIL", String.raw`[A-Za-z0-9._%+-]+ ?[(\[]at[)\]] ?[A-Za-z0-9.-]+(?: ?[(\[]dot[)\]] ?[A-Za-z]{2,})*`, 0, free, whole),
  rule("ID", String.raw`[1-9](?:(?:[ \-]|\r?\n)?[0-9]){16}(?:[ \-]|\r?\n)?[0-9Xx]`, 0, word, id18),
  rule("ID", String.raw`[1-9][0-9]{14}`, 0, word, id15),
  rule("ID", String.raw`[0-9]{3}-[0-9]{2}-[0-9]{4}`, 0, digit, whole),
  rule("ID", String.raw`(?i:ssn|social security)[^0-9A-Za-z\n]{0,4}(?i:number |no\.? )?(?i:is )?([0-9]{3} ?[0-9]{2} ?[0-9]{4})`, 1, digit, whole),
  rule("ID", String.raw`[A-CEGHJ-PR-TW-Z]{2} ?[0-9]{2} ?[0-9]{2} ?[0-9]{2} ?[A-D]`, 0, word, whole),
  rule("ID", String.raw`(?i:护照|通行证|passport)[^A-Za-z0-9]{0,8}(?i:number |no\.? ?)?(?i:is )?([A-Z]{0,2}[0-9]{7,9})`, 1, word, whole),
  rule("ID", String.raw`[京津沪渝冀豫云辽黑湘皖鲁新苏浙赣鄂桂甘晋蒙陕吉闽贵粤青藏川宁琼][A-HJ-NP-Z][·• -]?[A-HJ-NP-Z0-9]{5,6}`, 0, word, plate),
  rule("CARD", String.raw`[A-Z]{2}[0-9]{2}(?: ?[A-Z0-9]{4}){2,7}(?: ?[A-Z0-9]{1,4})?`, 0, word, iban),
  rule("CARD", String.raw`[0-9](?:[ -]?[0-9]){12,18}`, 0, digit, card),
  rule("CARD", String.raw`(?:卡号|银行卡|银行账号|银行账户)[^0-9A-Za-z，。；\n]{0,4}([0-9](?:[ -]?[0-9]){9,22})`, 1, digit, whole),
  rule("PHONE", String.raw`(?:(?:\+|00)?86(?:[ \-]|\r?\n)?)?1(?:[ \-]|\r?\n)?[3-9](?:(?:[ \-]|\r?\n)?[0-9]){9}`, 0, digit, mobile),
  rule("PHONE", String.raw`[幺一][三四五六七八九][零〇一二三四五六七八九幺]{9}`, 0, free, whole),
  rule("PHONE", String.raw`\+[1-9][0-9]{0,2}(?:[ .()-]{0,2}[0-9]){6,12}`, 0, digit, whole),
  rule("PHONE", String.raw`\(?[2-9][0-9]{2}\)?[-. ]?[2-9][0-9]{2}[-. ][0-9]{4}`, 0, digit, whole),
  rule("PHONE", String.raw`[(（]0[0-9]{2,3}[)）][- ]?[0-9]{7,8}`, 0, digit, whole),
  rule("PHONE", String.raw`0[0-9]{2,3}[- ][0-9]{7,8}`, 0, digit, whole),
  rule("PHONE", String.raw`0[0-9]{2,4} [0-9]{3,4} [0-9]{3,4}`, 0, digit, whole),
  rule("PHONE", String.raw`0(?:10|2[0-9]|[3-9][0-9]{2})[2-8][0-9]{6,7}`, 0, digit, whole),
  rule("PHONE", String.raw`07[0-9]{3}[ -]?[0-9]{3}[ -]?[0-9]{3}`, 0, digit, whole),
  rule("PHONE", String.raw`(?i:电话|手机|座机|联系方式|号码|phone|mobile|cell|tel)(?i:号码|号| number| no\.?)?[^0-9A-Za-z，。；\n]{0,4}(?i:is )?([0-9][0-9 -]{5,14}[0-9])`, 1, digit, toldPhone),
  rule("ADDRESS", String.raw`[\x{4e00}-\x{9fff}0-9]{2,30}(?:路|街|道|巷|胡同|弄) ?[0-9]{1,5}(?:[-之][0-9]{1,4})? ?(?:弄|号)(?: ?[0-9]{1,5} ?号)?(?: ?[\x{4e00}-\x{9fff}0-9A-Za-z-]{0,20}? ?[0-9]{1,5} ?(?:室|房|户|单元|号楼|栋|幢|座|层|楼))*(?: ?[0-9]{3,5})?`, 0, digit, chineseAddress),
  rule("ADDRESS", String.raw`[\x{4e00}-\x{9fff}]{2,16}(?:小区|花园|公寓|家园|新村|苑|大厦|校区|宿舍|公馆|山庄|村) ?(?:[0-9]{1,3}-[0-9]{1,3}(?:-[0-9]{2,5})?|(?:[A-Za-z0-9]{1,4} ?(?:号楼|栋|幢|座|单元|号院|号|楼|期) ?){1,3}(?:[0-9]{2,5} ?(?:室|房|户)?)?)`, 0, digit, whole),
  rule("ADDRESS", String.raw`(?:(?:Flat|Apt|Unit) [0-9A-Z]{1,4}, )?[0-9]{1,5}[A-Za-z]? (?:(?:N|S|E|W)\.? )?(?:[A-Z][A-Za-z']+ ){1,3}(?:Street|St|Road|Rd|Avenue|Ave|Lane|Ln|Drive|Dr|Boulevard|Blvd|Court|Ct|Square|Sq|Way|Close|Terrace|Place|Pl)(?:\.?,? (?:Apt|Apartment|Unit|Suite|Ste|Flat|Room)\.? ?[A-Za-z0-9-]{1,6})?`, 0, word, whole),
  rule("ADDRESS", String.raw`[0-9]{1,5}[a-z]? [a-z]{3,} (?:street|avenue|boulevard)`, 0, word, whole),
  rule("ADDRESS", String.raw`[A-PR-UWYZ]{1,2}[0-9][A-Z0-9]? [0-9][ABD-HJLNP-UW-Z]{2}`, 0, word, postcode),
  rule("ADDRESS", String.raw`, ((?:A[KLRZ]|C[AOT]|D[CE]|FL|GA|HI|I[ADLN]|K[SY]|LA|M[ADEINOST]|N[CDEHJMVY]|O[HKR]|PA|RI|S[CD]|T[NX]|UT|V[AT]|W[AIVY]) [0-9]{5}(?:-[0-9]{4})?)`, 1, word, whole),
  rule("IP", String.raw`[0-9]{1,3}(?:\.[0-9]{1,3}){3}`, 0, word, publicIp),
  rule("IP", String.raw`(?:[0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}`, 0, word, whole),
  rule("IP", String.raw`(?:[0-9A-Fa-f]{1,4}:){2,6}(?::[0-9A-Fa-f]{1,4}){1,5}`, 0, word, whole),
  rule("OTHER", String.raw`(?i:微信号|微信账号|微信 ?id|wechat id|wxid)[^0-9A-Za-z，。；\n]{0,4}(?i:is )?([A-Za-z][A-Za-z0-9_-]{5,19})`, 1, word, whole),
  rule("OTHER", String.raw`(?i:微信|wechat|vx|wx)[^0-9A-Za-z，。；\n]{0,4}(?i:is )?([A-Za-z][A-Za-z0-9_-]{5,19})`, 1, word, handle),
  rule("OTHER", String.raw`(?:生日|出生日期|出生)[^0-9A-Za-z，。；\n]{0,4}([0-9]{4} ?[年./-] ?[0-9]{1,2} ?[月./-] ?[0-9]{1,2} ?日?)`, 1, digit, whole),
  rule("OTHER", String.raw`(?i:born on|birthday is|date of birth:?|dob:?) (?:the )?((?:[0-9]{1,2}(?:st|nd|rd|th)? )?[A-Z][a-z]{2,8}\.? (?:[0-9]{1,2}(?:st|nd|rd|th)?,? )?[0-9]{4}|[0-9]{1,4}[./-][0-9]{1,2}[./-][0-9]{1,4})`, 1, digit, whole),
  rule("OTHER", String.raw`(?i:qq)号?[^0-9A-Za-z，。；\n]{0,4}([1-9][0-9]{4,10})`, 1, digit, whole),
];

/** 逐条规则的写法，供核对两份实现是不是同一张表。 */
export const RULES = [NAME_FINDERS, SECRETS, PATTERNS].map((rules) =>
  rules.map(({ kind, source, group }) => ({ kind, pattern: source, group })),
);

const PLACEHOLDER =
  /(?:⟦|\[\[?|【|<)\s*(SECRET|NAME|EMAIL|ID|CARD|PHONE|ADDRESS|IP|OTHER)\s*[_ -]\s*([0-9]{1,4})\s*(?:⟧|\]\]?|】|>)/gi;
const LEFTOVER =
  /[⟦⟧]|(?:^|[^A-Za-z0-9_])(?:SECRET|NAME|EMAIL|ID|CARD|PHONE|ADDRESS|IP|OTHER)_[0-9]{1,4}(?:$|[^A-Za-z0-9_])/;
const keyOf = (kind, number) => `${kind.toUpperCase()}_${number.replace(/^0+/, "")}`;

/** 只为匹配而折一遍：全角数字、字母与几个符号写成半角，长短不一的连字符写成同一个。字数不变。 */
const fold = (text) =>
  text
    .replace(/[０-９Ａ-Ｚａ-ｚ＠．＋－＿／＝]/g, (c) => String.fromCharCode(c.charCodeAt(0) - 0xfee0))
    .replace(/[\u3000\u00a0]/g, " ")
    .replace(/[\u2010-\u2013\u2212]/g, "-");

const AROUND_CHARS = 12;

/** 一条规则的全部命中。没过核对的从它的下一个字重新找；卡号与邮箱除外。 */
function hits(text, { kind, pattern, group, boundary, check }) {
  const found = [];
  pattern.lastIndex = 0;
  for (let match = pattern.exec(text); match; match = pattern.exec(text)) {
    let end = match.index + match[0].length - (group ? (match[group + 1] ?? "").length : 0);
    let start = end - match[group].length;
    if (kind === "ADDRESS") {
      const span = addressSpan(match[group]);
      [start, end] = [start + span[0], start + span[1]];
    }
    const kept = check({
      before: [...text.slice(Math.max(0, start - 2 * AROUND_CHARS), start)].slice(-AROUND_CHARS).join(""),
      value: text.slice(start, end),
      after: [...text.slice(end, end + 2 * AROUND_CHARS)].slice(0, AROUND_CHARS).join(""),
    });
    const stop = start + kept;
    const good = kept > 0 && !(start > 0 && boundary(text[start - 1])) && !(stop < text.length && boundary(text[stop]));
    if (good) found.push([start, stop]);
    if (good && kind === "ADDRESS") pattern.lastIndex = stop; // 一段里可能还有下一个住址。
    if (!good && kind !== "CARD" && kind !== "EMAIL") pattern.lastIndex = match.index + 1;
  }
  return found;
}

const isAscii = (text) => /^[\x00-\x7f]*$/.test(text);
const byCodePoint = (a, b) => {
  const [x, y] = [[...a], [...b]].map((s) => s.map((c) => c.codePointAt(0)));
  for (let i = 0; i < Math.min(x.length, y.length); i += 1) if (x[i] !== y[i]) return x[i] - y[i];
  return x.length - y.length;
};

/** 把占位换成空格。逐个核对数字有没有丢之前先过一遍：占位里的序号不是原文的数字。 */
export const withoutPlaceholders = (text) => text.replace(PLACEHOLDER, " ");

/** 还原之后还剩着占位的样子：凭据、模型自己编的，或写走样到认不出的。这样的一条整条不要。 */
export const hasPlaceholder = (text) => text.search(PLACEHOLDER) >= 0 || LEFTOVER.test(text);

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
      const clean = fold(text.trim());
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

  /** 先从这几段里认出名字，再逐段去抹：名字在后一段才自我介绍，前一段也要抹掉。 */
  learn(texts) {
    for (const text of texts) {
      const folded = fold(text);
      this.#add(
        NAME_FINDERS.flatMap((finder) => hits(folded, finder)).map(([start, end]) => ({
          kind: "NAME",
          text: folded.slice(start, end),
        })),
      );
    }
  }

  redact(text) {
    this.learn([text]);
    const folded = fold(text);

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
      for (const one of rules) for (const [start, end] of hits(folded, one)) claim(start, end, one.kind);
    };
    run(SECRETS);
    for (const term of this.#terms) {
      const pattern = new RegExp(term.text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "gi");
      const boundary = isAscii(term.text) ? word : free;
      for (const { index, 0: match } of folded.matchAll(pattern)) {
        const end = index + match.length;
        if (!(index > 0 && boundary(folded[index - 1])) && !(end < folded.length && boundary(folded[end]))) {
          claim(index, end, term.kind);
        }
      }
    }
    run(PATTERNS);

    // 原文里本来就写着的占位不能占用，否则还原时会认错。
    const literal = new Set([...text.matchAll(PLACEHOLDER)].map(([, kind, number]) => keyOf(kind, number)));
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
    } while (literal.has(key));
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
      const key = keyOf(kind, number);
      return this.#values.get(key) ?? (secrets ? this.#secrets.get(key) : undefined) ?? whole;
    });
  }
}
