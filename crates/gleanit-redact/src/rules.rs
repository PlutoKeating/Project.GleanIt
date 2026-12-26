//! 规则表与核对。次序、写法、词表与 `spec/conformance/redaction.mjs` 逐条对应，改一处要改两处。

use std::sync::LazyLock;

use regex::Regex;

use crate::Kind;

/// 一次命中的前后文。都已折成半角。
pub(crate) struct Found<'a> {
    pub before: &'a str,
    pub value: &'a str,
    pub after: &'a str,
}

/// 命中的字节长度里要留下多少；不算数就是 `None`。
type Check = fn(&Found<'_>) -> Option<usize>;

pub(crate) struct Rule {
    pub kind: Kind,
    pub pattern: Option<Regex>,
    /// 命中的是第几组；0 是整段。
    pub group: usize,
    /// 前后紧挨着这些字符时不算。
    pub boundary: Boundary,
    pub check: Check,
}

#[derive(Clone, Copy)]
pub(crate) enum Boundary {
    None,
    /// 前后不能是 ASCII 数字。
    Digit,
    /// 前后不能是 ASCII 字母、数字或下划线。
    Word,
}

impl Boundary {
    pub(crate) const fn stops(self, c: char) -> bool {
        match self {
            Self::None => false,
            Self::Digit => c.is_ascii_digit(),
            Self::Word => c.is_ascii_alphanumeric() || c == '_',
        }
    }
}

/// 住址从这些字之后开始；没有进括号的几个是地名自己带着的字，不算。
static ADDRESS_LEADS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"让胡路|从化|离石|住宅|看丹|(路过|经过|穿过|看房?|见面|碰面|集合|出发|[我你他她们]家|[在到于是往去寄住送址的从离搬租找给把被让陪跟了我你他她们])").ok()
});
/// 紧挨在住址前面的时间与动作。
static ADDRESS_BEFORE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:上|下|这|本)?个?(?:周|星期|礼拜)[一二三四五六日天末]|[上下]个?(?:周|月)|月[底初]|[今明昨前后][天晚早年]|早上|上午|中午|下午|傍晚|晚上|夜里|凌晨|刚才|刚刚|现在|以后|之前|平时|每天|每周|[0-9]{1,2}月(?:[0-9]{1,2}[日号])?|(?:[0-9]{1,2}|[一二两三四五六七八九十]{1,3})点(?:半|钟|[0-9]{1,2}分?)?|约|见|看|帮|请)").ok()
});
/// 门牌已经写全的一截。
static ADDRESS_WHOLE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?:路|街|道|巷|胡同|弄|小区|花园|公寓|家园|新村|苑|大厦|校区|宿舍|公馆|山庄|村) ?[0-9A-Za-z].*(?:弄|号|室|房|户|单元|栋|幢|座|层|楼|期|[0-9])").ok()
});
/// 「北京东路」「中山北路」里的地名是路名，不是住址的开头。
static ROAD_NAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[东南西北中]?[一二三四五0-9]?(?:路|街|大街|道|大道|巷)").ok());
/// 省与常见的城市：前面紧挨着人名时，靠它看出住址从哪里开始。
const REGIONS: &[&str] = &[
    "北京",
    "上海",
    "天津",
    "重庆",
    "河北",
    "山西",
    "辽宁",
    "吉林",
    "黑龙江",
    "江苏",
    "浙江",
    "安徽",
    "福建",
    "江西",
    "山东",
    "河南",
    "湖北",
    "湖南",
    "广东",
    "海南",
    "四川",
    "贵州",
    "云南",
    "陕西",
    "甘肃",
    "青海",
    "台湾",
    "内蒙古",
    "广西",
    "西藏",
    "宁夏",
    "新疆",
    "香港",
    "澳门",
    "石家庄",
    "太原",
    "沈阳",
    "大连",
    "长春",
    "哈尔滨",
    "南京",
    "苏州",
    "无锡",
    "常州",
    "南通",
    "徐州",
    "扬州",
    "杭州",
    "宁波",
    "温州",
    "嘉兴",
    "绍兴",
    "金华",
    "合肥",
    "福州",
    "厦门",
    "泉州",
    "南昌",
    "济南",
    "青岛",
    "烟台",
    "郑州",
    "洛阳",
    "武汉",
    "长沙",
    "广州",
    "深圳",
    "珠海",
    "佛山",
    "东莞",
    "惠州",
    "中山",
    "南宁",
    "桂林",
    "海口",
    "三亚",
    "成都",
    "贵阳",
    "昆明",
    "西安",
    "兰州",
    "西宁",
    "银川",
    "乌鲁木齐",
];

/// 自我介绍里，名字从第三个字起遇到这些字就结束。
const NAME_STOPS: &str = "的是在今住来和也就从了吗呢吧啊呀不很说给跟与及或把被让这那你我他她它个";
/// 名字后面常紧跟着的词。
const NAME_FOLLOWS: &[&str] = &[
    "明天", "昨天", "后天", "前天", "现在", "刚刚", "刚才", "正在", "目前", "以前", "已经", "一直",
    "去年", "明年", "本人", "同学", "老师", "先生", "女士", "经理", "电话", "手机", "身份", "邮箱",
    "微信", "地址", "看过", "看看",
];
const SURNAMES: &str = "王李张刘陈杨黄赵吴周徐孙马朱胡郭何高林罗郑梁谢宋唐许韩冯邓曹彭曾肖田董袁潘于蒋蔡余杜叶程苏魏吕丁任沈姚卢姜崔钟谭陆汪范金石廖贾夏韦付方白邹孟熊秦邱江尹薛闫段雷侯龙史陶黎贺顾毛郝龚邵万钱严覃武戴莫孔向汤温康施文牛樊葛邢安齐易乔伍庞颜倪庄聂章鲁岳翟殷詹申欧耿关兰焦俞左柳甘祝包宁尚符舒阮柯纪梅童凌毕单季裴霍涂成苗谷盛曲翁冉骆蓝路游辛靳管柴蒙鲍华喻祁蒲房滕屈饶解牟艾尤阳时穆农司卓古吉缪简车项连芦麦褚娄窦戚岑景党宫费卜冷晏席卫米柏宗瞿桂全佟应臧闵苟邬边卞姬师和仇栾隋商刁沙荣巫寇桑郎甄丛仲虞敖巩明佘池查麻苑迟邝";
const DOUBLE_SURNAMES: &[&str] = &[
    "欧阳", "司马", "上官", "诸葛", "东方", "皇甫", "尉迟", "公孙", "慕容", "令狐", "司徒", "夏侯",
    "宇文", "长孙", "南宫", "端木", "独孤", "百里",
];
/// 「我是」后面这样起头的是别的意思，不是名字。
const NOT_NAMES: &[&str] = &[
    "周末", "周一", "周二", "周三", "周四", "周五", "周六", "周日", "高中", "高兴", "高级", "高手",
    "高管", "高三", "高二", "高一", "方便", "方案", "江苏", "江西", "江南", "安徽", "安全", "安排",
    "安静", "白天", "白领", "马上", "马来", "全部", "全职", "全都", "常常", "温州", "温柔", "金融",
    "金牛", "黄牛", "石家", "单身", "单独", "单亲", "应该", "应届", "万一", "成都", "成年", "成员",
    "华为", "华人", "华东", "华南", "项目", "时候", "时间", "路人", "路过", "连续", "连夜", "甘肃",
    "明天", "明白", "左撇", "左右", "商人", "商家", "商务", "于是", "文科", "文员", "文盲", "严重",
    "严格", "牛年", "龙年", "古代", "管理", "管家", "关于", "关注", "关键", "夏天", "任何", "任务",
    "童年", "党员", "解决", "凌晨", "谷歌", "阳性", "农民", "申请", "房东", "房产", "司机", "胡说",
    "包括", "包工", "宁波", "宁夏", "程序", "广东", "向来", "何时", "何必", "米其", "麦当", "易怒",
    "于心", "未知", "未填", "匿名", "不详", "必填", "如下", "隐去", "保密",
];
/// 「我叫」后面这样起头的是叫别人、叫东西。
const CALLED_OTHERS: &str = "他她它你您了不过车醒停救谁什这那";
const CALLED_THINGS: &[&str] = &[
    "外卖", "滴滴", "快递", "大家", "服务", "保安", "妈妈", "爸爸", "朋友", "同事", "客服", "孩子",
    "老婆", "老公", "代驾", "跑腿", "美团", "师傅", "一声", "一下", "一辆",
];
/// 「叫我」后面这样写的不是称呼。
const NOT_NICKNAMES: &[&str] = &["小心", "小声", "老实", "老是", "小看"];
/// 到处都一样的用户名，认不出是谁。
const GENERIC_USERS: &[&str] = &[
    "root",
    "user",
    "users",
    "admin",
    "administrator",
    "ubuntu",
    "debian",
    "fedora",
    "runner",
    "home",
    "guest",
    "git",
    "app",
    "node",
    "www",
    "web",
    "dev",
    "test",
    "work",
    "data",
    "docker",
    "deploy",
    "jenkins",
    "vagrant",
    "ec2-user",
    "postgres",
    "shared",
    "public",
    "default",
    "all",
    "me",
    "you",
    "username",
    "name",
    "vscode",
    "builder",
    "linuxbrew",
];
/// 英文自我介绍后面这样起头的不是名字。
const NOT_ENGLISH_NAMES: &[&str] = &[
    "not",
    "the",
    "a",
    "an",
    "on",
    "in",
    "so",
    "very",
    "spelled",
    "pronounced",
    "below",
    "above",
    "american",
    "british",
    "chinese",
    "english",
    "german",
    "french",
    "japanese",
    "korean",
    "indian",
    "canadian",
    "australian",
    "italian",
    "spanish",
    "russian",
    "dutch",
    "european",
    "asian",
    "african",
    "vice",
    "chief",
    "head",
    "senior",
    "junior",
    "team",
    "product",
    "project",
    "software",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
    "ok",
    "okay",
    "sorry",
    "sure",
    "using",
    "going",
    "trying",
    "running",
    "working",
];
/// 小写写名字时，这些词表示名字到此为止。
const ENGLISH_FOLLOWS: &[&str] = &[
    "and", "i", "from", "but", "so", "the", "what", "not", "is", "or", "with", "at", "in", "on",
    "can", "please", "my", "we", "if", "by", "for",
];
/// 以「道」「路」结尾、后面跟数字也不是门牌的词。
const NOT_ROADS: &[&str] = &[
    "知道", "报道", "渠道", "频道", "通道", "管道", "轨道", "味道", "难道", "赛道", "思路", "线路",
    "电路", "链路", "一路", "走路", "回路", "套路", "迷路", "半路", "铁路", "隧道", "公道", "跑道",
    "一道", "几道", "这道", "那道", "每道",
];
/// 写在「密码：」后面、但说的是状态或类型。
const NOT_SECRETS: &[&str] = &[
    "required",
    "optional",
    "string",
    "number",
    "boolean",
    "undefined",
    "null",
    "none",
    "true",
    "false",
    "invalid",
    "incorrect",
    "expired",
    "missing",
    "hidden",
    "redacted",
    "changeme",
    "function",
    "object",
    "default",
    "enabled",
    "disabled",
];
const NOT_MAIL_ENDINGS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "svg", "webp", "css", "js", "ts", "tsx", "json", "pdf", "mp4",
    "local", "internal",
];

fn whole(found: &Found<'_>) -> Option<usize> {
    Some(found.value.len())
}

fn keep_if(found: &Found<'_>, good: bool) -> Option<usize> {
    good.then_some(found.value.len())
}

fn digits_of(text: &str) -> Vec<u32> {
    text.chars().filter_map(|c| c.to_digit(10)).collect()
}

/// 从长到短，每个「后面不再是数字」的断点：整段，以及各个分隔之前。
fn stops(found: &Found<'_>, inside: fn(char) -> bool) -> Vec<usize> {
    let mut ends: Vec<usize> = found
        .value
        .char_indices()
        .filter(|(_, c)| !inside(*c))
        .map(|(at, _)| at)
        .collect();
    if !found.after.chars().next().is_some_and(inside) {
        ends.push(found.value.len());
    }
    ends.reverse();
    ends
}

fn luhn(text: &str) -> bool {
    let digits = digits_of(text);
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(index, digit)| {
            if index % 2 == 1 {
                let doubled = digit * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                *digit
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

fn card(found: &Found<'_>) -> Option<usize> {
    let ends = stops(found, |c| c.is_ascii_digit());
    // 银联卡 62 开头、16 到 19 位，不是每家都按 Luhn 校验。
    let union =
        |end: &usize| found.value.starts_with("62") && digits_of(&found.value[..*end]).len() >= 16;
    ends.iter()
        .find(|end| union(end) || luhn(&found.value[..**end]))
        .copied()
}

fn iban_ok(text: &str) -> bool {
    let compact: Vec<char> = text.chars().filter(|c| *c != ' ').collect();
    if !(15..=34).contains(&compact.len()) {
        return false;
    }
    let (head, tail) = compact.split_at(4);
    let mut rest = 0_u32;
    for c in tail.iter().chain(head) {
        let Some(value) = c.to_digit(36) else {
            return false;
        };
        rest = if value > 9 {
            (rest * 100 + value) % 97
        } else {
            (rest * 10 + value) % 97
        };
    }
    rest == 1
}

fn iban(found: &Found<'_>) -> Option<usize> {
    stops(found, |c| c.is_ascii_alphanumeric())
        .into_iter()
        .find(|end| iban_ok(&found.value[..*end]))
}

/// 省份两位与月日都合法。
fn citizen(digits: &str, date_at: usize) -> bool {
    let number = |at: usize, len: usize| {
        digits
            .get(at..at + len)
            .and_then(|part| part.parse::<u32>().ok())
            .unwrap_or_default()
    };
    matches!(number(0, 2), 11..=15 | 21..=23 | 31..=37 | 41..=46 | 50..=54 | 61..=65 | 71 | 81 | 82)
        && (1..=12).contains(&number(date_at, 2))
        && (1..=31).contains(&number(date_at + 2, 2))
}

fn id18(found: &Found<'_>) -> Option<usize> {
    let compact: String = found
        .value
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let breaks = found.value.split([' ', '-', '\n']).count() - 1;
    keep_if(
        found,
        breaks <= 3
            && ["18", "19", "20"]
                .iter()
                .any(|c| compact.get(6..8) == Some(c))
            && citizen(&compact, 10),
    )
}

fn id15(found: &Found<'_>) -> Option<usize> {
    keep_if(found, citizen(found.value, 8))
}

fn mobile(found: &Found<'_>) -> Option<usize> {
    let mut body = found.value;
    if digits_of(body).len() > 11 {
        body = body.trim_start_matches(['+', '0']);
        body = body.strip_prefix("86")?;
        body = body.trim_start_matches([' ', '-', '\r', '\n']);
    }
    let groups: Vec<usize> = body
        .split([' ', '-', '\n'])
        .map(|part| part.trim_end_matches('\r').len())
        .collect();
    let usual = matches!(groups.as_slice(), [11] | [3, 8] | [7, 4] | [3, 4, 4]);
    keep_if(found, usual || (groups.len() == 2 && body.contains('\n')))
}

fn told_phone(found: &Found<'_>) -> Option<usize> {
    let date = ["19", "20"].iter().any(|c| found.value.starts_with(c))
        && found.value.as_bytes().get(4) == Some(&b'-');
    keep_if(
        found,
        (7..=12).contains(&digits_of(found.value).len()) && !date,
    )
}

fn plate(found: &Found<'_>) -> Option<usize> {
    keep_if(found, digits_of(found.value).len() >= 2)
}

fn with_digit(found: &Found<'_>) -> Option<usize> {
    keep_if(found, found.value.contains(|c: char| c.is_ascii_digit()))
}

fn handle(found: &Found<'_>) -> Option<usize> {
    keep_if(
        found,
        found
            .value
            .contains(|c: char| c.is_ascii_digit() || c == '_'),
    )
}

/// 引号里的取到引号为止；没有引号的去掉句末标点。
fn secret_value(found: &Found<'_>) -> Option<usize> {
    let quote = found
        .before
        .chars()
        .next_back()
        .filter(|c| "\"'`".contains(*c));
    let value = quote.map_or_else(
        || found.value.trim_end_matches(|c| ",.;)]}\"'`".contains(c)),
        |quote| found.value.split(quote).next().unwrap_or_default(),
    );
    let lower = value.to_ascii_lowercase();
    let word = lower.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
    let placeholder = ["$", "<", "{", "process.", "os.", "env.", "import."]
        .iter()
        .any(|start| lower.starts_with(start));
    (value.len() >= 4 && !NOT_SECRETS.contains(&word) && !placeholder).then_some(value.len())
}

/// 没写冒号：要有数字才当成凭据。
fn secret_loose(found: &Found<'_>) -> Option<usize> {
    secret_value(found).filter(|end| found.value[..*end].contains(|c: char| c.is_ascii_digit()))
}

fn mail(found: &Found<'_>) -> Option<usize> {
    let lower = found.value.to_ascii_lowercase();
    let ending = lower.rsplit('.').next().unwrap_or_default();
    keep_if(
        found,
        !NOT_MAIL_ENDINGS.contains(&ending) && !lower.starts_with("git@"),
    )
}

/// 公网地址才认得出人；写明是版本号的不算。
fn public_ip(found: &Found<'_>) -> Option<usize> {
    let mut parts = found.value.split('.').map(str::parse::<u8>);
    let (Some(Ok(a)), Some(Ok(b)), Some(Ok(_)), Some(Ok(_))) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let nobody = matches!(a, 0 | 10 | 127 | 255)
        || (a == 192 && b == 168)
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b));
    let before = found.before.trim_end().to_ascii_lowercase();
    let version = ["版本", "版本号", "version", "ver", "release"]
        .iter()
        .any(|word| before.ends_with(word));
    keep_if(found, !nobody && !version)
}

fn postcode(found: &Found<'_>) -> Option<usize> {
    let ordinary = ["GB", "TB", "ND", "RD", "ST", "TH"]
        .iter()
        .any(|end| found.value.ends_with(end));
    keep_if(found, !ordinary)
}

fn chinese_address(found: &Found<'_>) -> Option<usize> {
    let not_road = NOT_ROADS.iter().any(|word| {
        found.value.match_indices(word).any(|(at, _)| {
            found.value[at + word.len()..]
                .trim_start_matches(' ')
                .starts_with(|c: char| c.is_ascii_digit())
        })
    });
    keep_if(found, !not_road)
}

/// 规则找到的一段里，住址本身从哪里到哪里：前面的时间、动作与人名不算，后面另起的话也不算。
pub(crate) fn address_span(found: &str) -> (usize, usize) {
    let (mut start, mut end) = (0, found.len());
    if let Some(leads) = ADDRESS_LEADS.as_ref() {
        for lead in leads.captures_iter(found).filter_map(|c| c.get(1)) {
            let whole = ADDRESS_WHOLE
                .as_ref()
                .and_then(|whole| whole.find(&found[start..lead.start()]));
            if let Some(whole) = whole {
                end = start + whole.end();
                break;
            }
            start = lead.end();
        }
    }
    if let Some(before) = ADDRESS_BEFORE.as_ref() {
        while let Some(word) = before.find(&found[start..end]) {
            start += word.end();
        }
    }
    let address = &found[start..end];
    let region = REGIONS
        .iter()
        .filter_map(|name| address.find(name).map(|at| (at, name.len())))
        .min();
    if let Some((at, len)) = region
        && !address[..at].contains(|c| "省市区县镇乡".contains(c))
        && !ROAD_NAME
            .as_ref()
            .is_some_and(|road| road.is_match(&address[at + len..]))
    {
        start += at;
    }
    (start, end)
}

fn is_han(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

/// 姓有几个字；不像姓就是 0。
fn surname_chars(name: &str) -> usize {
    if DOUBLE_SURNAMES
        .iter()
        .any(|double| name.starts_with(double))
    {
        2
    } else {
        usize::from(name.chars().next().is_some_and(|c| SURNAMES.contains(c)))
    }
}

/// 名字到哪里为止。返回长度，以及是不是被后面的字截断的。
fn chinese_name(name: &str) -> (usize, bool) {
    let limit = match surname_chars(name) {
        2 => 4,
        1 => 3,
        _ => usize::MAX,
    };
    for (index, (at, c)) in name.char_indices().enumerate().skip(2) {
        if index >= limit
            || NAME_STOPS.contains(c)
            || NAME_FOLLOWS.iter().any(|word| name[at..].starts_with(word))
        {
            return (at, index < limit);
        }
    }
    (name.len(), false)
}

fn starts_with_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.starts_with(word))
}

/// 写明了「名字是」「姓名：」。
fn told_name(found: &Found<'_>) -> Option<usize> {
    (!starts_with_any(found.value, NOT_NAMES)).then(|| chinese_name(found.value).0)
}

fn called_name(found: &Found<'_>) -> Option<usize> {
    let other = found.value.starts_with(|c| CALLED_OTHERS.contains(c))
        || starts_with_any(found.value, CALLED_THINGS);
    (!other).then(|| chinese_name(found.value).0)
}

/// 「我是」后面要像姓名，而且到此为止，才算。
fn i_am_name(found: &Found<'_>) -> Option<usize> {
    if surname_chars(found.value) == 0 || starts_with_any(found.value, NOT_NAMES) {
        return None;
    }
    let (end, cut) = chinese_name(found.value);
    let ends_here = end == found.value.len() && !found.after.chars().next().is_some_and(is_han);
    (cut || ends_here).then_some(end)
}

fn nickname(found: &Found<'_>) -> Option<usize> {
    keep_if(found, !NOT_NICKNAMES.contains(&found.value))
}

/// 「my name is」后面：大写开头的连着取；全小写时最多取两个词。
fn english_name(found: &Found<'_>) -> Option<usize> {
    let mut end = 0;
    let mut lower = false;
    for (index, word) in found.value.split(' ').enumerate() {
        let small = word.starts_with(|c: char| c.is_ascii_lowercase());
        let known = word.to_ascii_lowercase();
        if index == 0 {
            if NOT_ENGLISH_NAMES.contains(&known.as_str())
                || ENGLISH_FOLLOWS.contains(&known.as_str())
            {
                return None;
            }
            lower = small;
            end = word.len();
        } else if small == lower
            && !ENGLISH_FOLLOWS.contains(&known.as_str())
            && !(lower && index > 1)
        {
            end += 1 + word.len();
        } else {
            break;
        }
    }
    Some(end)
}

/// 「I'm」后面：两个以上大写开头的词，或一个词之后就停住。
fn i_am_english(found: &Found<'_>) -> Option<usize> {
    let first = found.value.split(' ').next().unwrap_or_default();
    let several = found.value.contains(' ');
    let paused = found.after.is_empty()
        || found.after.starts_with([',', '.', '!'])
        || [" from ", " and "]
            .iter()
            .any(|word| found.after.starts_with(word));
    keep_if(
        found,
        !NOT_ENGLISH_NAMES.contains(&first.to_ascii_lowercase().as_str()) && (several || paused),
    )
}

fn speaking(found: &Found<'_>) -> Option<usize> {
    let rest = found.after.trim_start_matches(',');
    keep_if(
        found,
        [" speaking", " here", " from", " calling"]
            .iter()
            .any(|word| rest.starts_with(word)),
    )
}

/// 这台机器上的用户名认不认得出是谁。
#[must_use]
pub fn is_generic_user(name: &str) -> bool {
    name.chars().count() < 3 || GENERIC_USERS.contains(&name.to_ascii_lowercase().as_str())
}

fn home_user(found: &Found<'_>) -> Option<usize> {
    let name = found.value.trim_end_matches(['.', '-']);
    (!is_generic_user(name)).then_some(name.len())
}

/// 紧跟在「用户的名字是」后面的那个名字；不像名字就没有。
#[must_use]
pub fn name_at_start(text: &str) -> Option<&str> {
    let run = |good: fn(char) -> bool, most: usize| {
        let end = text
            .char_indices()
            .take(most)
            .find(|(_, c)| !good(*c))
            .map_or_else(
                || {
                    text.char_indices()
                        .nth(most)
                        .map_or(text.len(), |(at, _)| at)
                },
                |(at, _)| at,
            );
        &text[..end]
    };
    let kept = if text.starts_with(is_han) {
        let dotted = run(|c| is_han(c) || c == '·', 20);
        if dotted.contains('·') {
            return Some(dotted.trim_end_matches('·'));
        }
        let value = run(is_han, 4);
        called_name(&Found {
            before: "",
            value,
            after: &text[value.len()..],
        })
    } else {
        let value = run(|c| c.is_ascii_alphanumeric() || " '’-_.".contains(c), 40);
        english_name(&Found {
            before: "",
            value: value.trim_end_matches([' ', '.']),
            after: "",
        })
    }?;
    Some(&text[..kept]).filter(|name| !name.is_empty())
}

/// 可有可无的一个分隔：空格、连字符或换行。
macro_rules! sep {
    () => {
        r"(?:[ \-]|\r?\n)?"
    };
}
macro_rules! han {
    () => {
        r"\x{4e00}-\x{9fff}"
    };
}
macro_rules! capital {
    ($more:literal) => {
        concat!("([A-Z][A-Za-z'’-]+(?: [A-Z][A-Za-z'’-]+)", $more, ")")
    };
}

fn rule(kind: Kind, pattern: &str, group: usize, boundary: Boundary, check: Check) -> Rule {
    Rule {
        kind,
        pattern: Regex::new(pattern).ok(),
        group,
        boundary,
        check,
    }
}

/// 自我介绍与家目录里的用户名：抓到以后，同一个名字在全文里都要抹。
#[rustfmt::skip]
pub(crate) static NAME_FINDERS: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    use Boundary::None as Free;
    let name = |pattern: &str, check: Check| rule(Kind::Name, pattern, 1, Free, check);
    vec![
        name(concat!(r"(?:我的名字是|我的名字叫|我的真名是|我的真名叫|我本名叫?|我大名叫?|本人姓名|姓名|收件人|收货人|联系人|户名)[：:是\s]*([", han!(), "]{2,4})"), told_name),
        name(concat!(r"我叫(?:做|作)?[：:\s]*([", han!(), "]{2,4})"), called_name),
        name(concat!(r"(?:我是|我就是|本人)[：:\s]*([", han!(), "]{2,4})"), i_am_name),
        name(concat!("叫我([小老阿][", han!(), "])"), nickname),
        name(r"(?i:my (?:full |real )?name(?: is|'s|’s)|i am called|please call me) +([A-Za-z][A-Za-z'’-]+(?: [A-Za-z][A-Za-z'’-]+){0,2})", english_name),
        name(concat!("(?:I'm|I’m|I am) +", capital!("{0,2}")), i_am_english),
        name(concat!("(?i:this is) +", capital!("{0,2}")), speaking),
        name(concat!(r"(?i:name|recipient|contact|attn|ship to|signed)\s*[:,] *", capital!("{1,2}")), whole),
        name(concat!(r"(?i:regards|sincerely|cheers|yours|best|thanks),?[ ]*\r?\n+[ ]*", capital!("{1,2}")), whole),
        name(r"(?:/home/|/Users/|\\Users\\)([A-Za-z0-9._-]{2,32})", home_user),
    ]
});

#[rustfmt::skip]
pub(crate) static SECRETS: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    use Boundary::{None as Free, Word};
    let secret = |pattern: &str, group: usize, boundary: Boundary, check: Check| rule(Kind::Secret, pattern, group, boundary, check);
    vec![
        secret(r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)", 0, Free, whole),
        secret(r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}", 0, Word, whole),
        secret(r"(?:sk|pk|rk|ghp|gho|ghs|ghu|github_pat|glpat|xoxb|xoxp|xoxa|xoxs|npm|hf|shpat|pypi|AKIA|AIza)[-_]?[A-Za-z0-9_-]{16,}", 0, Word, with_digit),
        secret(r#"[A-Za-z]_(?i:pass|key)["'`]?\s*[:=]\s*["'`]?([!-~]{4,})"#, 1, Free, secret_value),
        secret(r"(?i:bearer|basic) +([A-Za-z0-9._~+/=-]{16,})", 1, Free, with_digit),
        secret(r"://[^\s:/@]+:([^\s@/]+)(@)", 1, Free, whole),
        secret(r#"(?i:password|passwd|passphrase|passcode|pwd|secret|token|api[_ -]?key|access[_ -]?key|密码|口令|密钥)[A-Za-z_-]{0,20}["'`]?\s*(?:[:=：]|=>|是|为)\s*["'`]?([!-~]{4,})"#, 1, Free, secret_value),
        secret(r"(?i:password|passphrase|passcode|token|secret|api key)(?i: is| was)? +([!-~]{4,})", 1, Free, secret_loose),
        secret(r"(?:密码|口令)[^!-~，。；！？\n]{0,4}([!-~]{4,})", 1, Free, secret_loose),
        secret(r"(?i:验证码|动态码|取件码|verification code|one-time code|security code)[^0-9A-Za-z，。；\n]{0,4}(?i:is )?([0-9]{4,8})", 1, Boundary::Digit, whole),
    ]
});

#[rustfmt::skip]
pub(crate) static PATTERNS: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    use Boundary::{Digit, None as Free, Word};
    vec![
        rule(Kind::Email, r"[A-Za-z0-9._%+-]+@(?:\r?\n)?[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", 0, Free, mail),
        rule(Kind::Email, r"[A-Za-z0-9._%+-]+ ?[(\[]at[)\]] ?[A-Za-z0-9.-]+(?: ?[(\[]dot[)\]] ?[A-Za-z]{2,})*", 0, Free, whole),
        rule(Kind::Id, concat!("[1-9](?:", sep!(), "[0-9]){16}", sep!(), "[0-9Xx]"), 0, Word, id18),
        rule(Kind::Id, r"[1-9][0-9]{14}", 0, Word, id15),
        rule(Kind::Id, r"[0-9]{3}-[0-9]{2}-[0-9]{4}", 0, Digit, whole),
        rule(Kind::Id, r"(?i:ssn|social security)[^0-9A-Za-z\n]{0,4}(?i:number |no\.? )?(?i:is )?([0-9]{3} ?[0-9]{2} ?[0-9]{4})", 1, Digit, whole),
        rule(Kind::Id, r"[A-CEGHJ-PR-TW-Z]{2} ?[0-9]{2} ?[0-9]{2} ?[0-9]{2} ?[A-D]", 0, Word, whole),
        rule(Kind::Id, r"(?i:护照|通行证|passport)[^A-Za-z0-9]{0,8}(?i:number |no\.? ?)?(?i:is )?([A-Z]{0,2}[0-9]{7,9})", 1, Word, whole),
        rule(Kind::Id, r"[京津沪渝冀豫云辽黑湘皖鲁新苏浙赣鄂桂甘晋蒙陕吉闽贵粤青藏川宁琼][A-HJ-NP-Z][·• -]?[A-HJ-NP-Z0-9]{5,6}", 0, Word, plate),
        rule(Kind::Card, r"[A-Z]{2}[0-9]{2}(?: ?[A-Z0-9]{4}){2,7}(?: ?[A-Z0-9]{1,4})?", 0, Word, iban),
        rule(Kind::Card, r"[0-9](?:[ -]?[0-9]){12,18}", 0, Digit, card),
        rule(Kind::Card, r"(?:卡号|银行卡|银行账号|银行账户)[^0-9A-Za-z，。；\n]{0,4}([0-9](?:[ -]?[0-9]){9,22})", 1, Digit, whole),
        rule(Kind::Phone, concat!(r"(?:(?:\+|00)?86", sep!(), ")?1", sep!(), "[3-9](?:", sep!(), "[0-9]){9}"), 0, Digit, mobile),
        rule(Kind::Phone, r"[幺一][三四五六七八九][零〇一二三四五六七八九幺]{9}", 0, Free, whole),
        rule(Kind::Phone, r"\+[1-9][0-9]{0,2}(?:[ .()-]{0,2}[0-9]){6,12}", 0, Digit, whole),
        rule(Kind::Phone, r"\(?[2-9][0-9]{2}\)?[-. ]?[2-9][0-9]{2}[-. ][0-9]{4}", 0, Digit, whole),
        rule(Kind::Phone, r"[(（]0[0-9]{2,3}[)）][- ]?[0-9]{7,8}", 0, Digit, whole),
        rule(Kind::Phone, r"0[0-9]{2,3}[- ][0-9]{7,8}", 0, Digit, whole),
        rule(Kind::Phone, r"0[0-9]{2,4} [0-9]{3,4} [0-9]{3,4}", 0, Digit, whole),
        rule(Kind::Phone, r"0(?:10|2[0-9]|[3-9][0-9]{2})[2-8][0-9]{6,7}", 0, Digit, whole),
        rule(Kind::Phone, r"07[0-9]{3}[ -]?[0-9]{3}[ -]?[0-9]{3}", 0, Digit, whole),
        rule(Kind::Phone, r"(?i:电话|手机|座机|联系方式|号码|phone|mobile|cell|tel)(?i:号码|号| number| no\.?)?[^0-9A-Za-z，。；\n]{0,4}(?i:is )?([0-9][0-9 -]{5,14}[0-9])", 1, Digit, told_phone),
        rule(Kind::Address, concat!("[", han!(), "0-9]{2,30}(?:路|街|道|巷|胡同|弄) ?[0-9]{1,5}(?:[-之][0-9]{1,4})? ?(?:弄|号)(?: ?[0-9]{1,5} ?号)?(?: ?[", han!(), "0-9A-Za-z-]{0,20}? ?[0-9]{1,5} ?(?:室|房|户|单元|号楼|栋|幢|座|层|楼))*(?: ?[0-9]{3,5})?"), 0, Digit, chinese_address),
        rule(Kind::Address, concat!("[", han!(), "]{2,16}(?:小区|花园|公寓|家园|新村|苑|大厦|校区|宿舍|公馆|山庄|村) ?(?:[0-9]{1,3}-[0-9]{1,3}(?:-[0-9]{2,5})?|(?:[A-Za-z0-9]{1,4} ?(?:号楼|栋|幢|座|单元|号院|号|楼|期) ?){1,3}(?:[0-9]{2,5} ?(?:室|房|户)?)?)"), 0, Digit, whole),
        rule(Kind::Address, r"(?:(?:Flat|Apt|Unit) [0-9A-Z]{1,4}, )?[0-9]{1,5}[A-Za-z]? (?:(?:N|S|E|W)\.? )?(?:[A-Z][A-Za-z']+ ){1,3}(?:Street|St|Road|Rd|Avenue|Ave|Lane|Ln|Drive|Dr|Boulevard|Blvd|Court|Ct|Square|Sq|Way|Close|Terrace|Place|Pl)(?:\.?,? (?:Apt|Apartment|Unit|Suite|Ste|Flat|Room)\.? ?[A-Za-z0-9-]{1,6})?", 0, Word, whole),
        rule(Kind::Address, r"[0-9]{1,5}[a-z]? [a-z]{3,} (?:street|avenue|boulevard)", 0, Word, whole),
        rule(Kind::Address, r"[A-PR-UWYZ]{1,2}[0-9][A-Z0-9]? [0-9][ABD-HJLNP-UW-Z]{2}", 0, Word, postcode),
        rule(Kind::Address, r", ((?:A[KLRZ]|C[AOT]|D[CE]|FL|GA|HI|I[ADLN]|K[SY]|LA|M[ADEINOST]|N[CDEHJMVY]|O[HKR]|PA|RI|S[CD]|T[NX]|UT|V[AT]|W[AIVY]) [0-9]{5}(?:-[0-9]{4})?)", 1, Word, whole),
        rule(Kind::Ip, r"[0-9]{1,3}(?:\.[0-9]{1,3}){3}", 0, Word, public_ip),
        rule(Kind::Ip, r"(?:[0-9A-Fa-f]{1,4}:){7}[0-9A-Fa-f]{1,4}", 0, Word, whole),
        rule(Kind::Ip, r"(?:[0-9A-Fa-f]{1,4}:){2,6}(?::[0-9A-Fa-f]{1,4}){1,5}", 0, Word, whole),
        rule(Kind::Other, r"(?i:微信号|微信账号|微信 ?id|wechat id|wxid)[^0-9A-Za-z，。；\n]{0,4}(?i:is )?([A-Za-z][A-Za-z0-9_-]{5,19})", 1, Word, whole),
        rule(Kind::Other, r"(?i:微信|wechat|vx|wx)[^0-9A-Za-z，。；\n]{0,4}(?i:is )?([A-Za-z][A-Za-z0-9_-]{5,19})", 1, Word, handle),
        rule(Kind::Other, r"(?:生日|出生日期|出生)[^0-9A-Za-z，。；\n]{0,4}([0-9]{4} ?[年./-] ?[0-9]{1,2} ?[月./-] ?[0-9]{1,2} ?日?)", 1, Digit, whole),
        rule(Kind::Other, r"(?i:born on|birthday is|date of birth:?|dob:?) (?:the )?((?:[0-9]{1,2}(?:st|nd|rd|th)? )?[A-Z][a-z]{2,8}\.? (?:[0-9]{1,2}(?:st|nd|rd|th)?,? )?[0-9]{4}|[0-9]{1,4}[./-][0-9]{1,2}[./-][0-9]{1,4})", 1, Digit, whole),
        rule(Kind::Other, r"(?i:qq)号?[^0-9A-Za-z，。；\n]{0,4}([1-9][0-9]{4,10})", 1, Digit, whole),
    ]
});
