//! The UI's words in each language Spotty speaks. The language starts as the
//! system's (or the one picked last time) and can be changed from the toolbar.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::group;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Ko,
    En,
    Ja,
    Zh,
}

impl Lang {
    pub const ALL: [Lang; 4] = [Lang::Ko, Lang::En, Lang::Ja, Lang::Zh];

    /// The language's own name for itself, for the language menu.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::Ko => "한국어",
            Lang::En => "English",
            Lang::Ja => "日本語",
            Lang::Zh => "简体中文",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::Ko => "ko",
            Lang::En => "en",
            Lang::Ja => "ja",
            Lang::Zh => "zh-CN",
        }
    }

    /// From a locale name such as "ko-KR", "en_US.UTF-8" or "zh-Hans-CN".
    pub fn from_locale(name: &str) -> Option<Lang> {
        let primary = name
            .split(['-', '_', '.'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match primary.as_str() {
            "ko" => Some(Lang::Ko),
            "en" => Some(Lang::En),
            "ja" => Some(Lang::Ja),
            "zh" => Some(Lang::Zh),
            _ => None,
        }
    }
}

static LANG: AtomicU8 = AtomicU8::new(0);

pub fn lang() -> Lang {
    Lang::ALL[LANG.load(Ordering::Relaxed) as usize]
}

/// Picks the starting language: the one saved last time, else the system's,
/// else English.
pub fn init() {
    let saved = crate::settings::get().lang.and_then(|s| Lang::from_locale(&s));
    let lang = saved
        .or_else(|| system_locale().and_then(|l| Lang::from_locale(&l)))
        .unwrap_or(Lang::En);
    store(lang);
}

/// Switches language and remembers the choice for the next launch.
pub fn set(lang: Lang) {
    store(lang);
    crate::settings::update(|s| s.lang = Some(lang.code().to_string()));
}

fn store(lang: Lang) {
    let ix = Lang::ALL.iter().position(|&l| l == lang).unwrap_or(0);
    LANG.store(ix as u8, Ordering::Relaxed);
    // gpui-component's own words (input context menu and the like).
    gpui_component::set_locale(lang.code());
}

fn system_locale() -> Option<String> {
    #[cfg(windows)]
    {
        use windows::Win32::Globalization::GetUserDefaultLocaleName;
        let mut buf = [0u16; 85];
        let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
        if n > 1 {
            return Some(String::from_utf16_lossy(&buf[..n as usize - 1]));
        }
        None
    }
    #[cfg(not(windows))]
    {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|v| std::env::var(v).ok())
            .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
    }
}

/// Every fixed string the UI shows.
pub struct Text {
    pub search: &'static str,
    pub all_files: &'static str,
    pub light: &'static str,
    pub dark: &'static str,
    pub follow_system: &'static str,
    pub details: &'static str,
    pub sniffing: &'static str,
    pub what_to_find: &'static str,
    pub select_for_details: &'static str,
    pub kind: &'static str,
    pub size: &'static str,
    pub location: &'static str,
    pub modified: &'static str,
    pub name: &'static str,
    pub path: &'static str,
    pub properties: &'static str,
    pub live_on: &'static str,
    pub live_off: &'static str,
    pub rescan: &'static str,
    pub restart_admin: &'static str,
    pub open_location: &'static str,
    pub folder: &'static str,
    pub file: &'static str,
    pub nothing_found: &'static str,
    pub nothing_found_hint: &'static str,
    pub language: &'static str,
    pub tray_open: &'static str,
    pub tray_keep_running: &'static str,
    pub tray_autostart: &'static str,
    pub tray_quit: &'static str,
    pub tray_hotkey: &'static str,
    pub hotkey_title: &'static str,
    pub hotkey_desc: &'static str,
    pub hotkey_press: &'static str,
    pub hotkey_off: &'static str,
    pub hotkey_taken: &'static str,
    pub hotkey_need_mod: &'static str,
    pub hotkey_turn_off: &'static str,
    pub save: &'static str,
    pub cancel: &'static str,
    pub drives: &'static str,
    pub local_disk: &'static str,
    pub usb_drive: &'static str,
    pub filter_title: &'static str,
    pub filter_ext: &'static str,
    pub filter_path: &'static str,
    pub filter_size: &'static str,
    pub filter_date: &'static str,
    pub filter_exclude: &'static str,
    pub hint_ext: &'static str,
    pub hint_path: &'static str,
    pub hint_size: &'static str,
    pub hint_date: &'static str,
    pub hint_exclude: &'static str,
    pub filter_enter: &'static str,
    pub filter_kind: &'static str,
    pub filter_type: &'static str,
    pub hint_kind: &'static str,
    pub hint_type: &'static str,
    pub filter_dupe: &'static str,
    pub hint_dupe: &'static str,
    pub preset_dates: &'static str,
    pub preset_sizes: &'static str,
    pub preset_custom: &'static str,
}

const KO: Text = Text {
    search: "검색  ( / 를 입력하면 확장자·경로·크기·날짜로 거를 수 있어요)",
    all_files: "모든 파일",
    light: "라이트",
    dark: "다크",
    follow_system: "시스템 설정 따르기",
    details: "세부 정보",
    sniffing: "킁킁, 파일 냄새 맡는 중",
    what_to_find: "무엇을 찾아볼까요?",
    select_for_details: "세부 정보를 보려면 항목을 선택하세요.",
    kind: "유형",
    size: "크기",
    location: "파일 위치",
    modified: "수정한 날짜",
    name: "이름",
    path: "경로",
    properties: "속성",
    live_on: "실시간 반영 중",
    live_off: "실시간 반영 꺼짐",
    rescan: "다시 색인",
    restart_admin: "관리자 권한으로 다시 실행",
    open_location: "파일 위치 열기(&I)",
    folder: "파일 폴더",
    file: "파일",
    nothing_found: "킁킁… 아무 냄새도 안 나요",
    nothing_found_hint: "다른 이름이나 더 짧은 단어로 찾아보세요.",
    language: "언어",
    tray_open: "열기",
    tray_keep_running: "창을 닫아도 계속 실행",
    tray_autostart: "Windows 시작 시 실행",
    tray_quit: "종료",
    tray_hotkey: "단축키 설정…",
    hotkey_title: "전역 단축키",
    hotkey_desc: "어디서든 이 키를 누르면 Spotty가 앞으로 나와요.",
    hotkey_press: "원하는 키 조합을 누르세요.",
    hotkey_off: "없음",
    hotkey_taken: "다른 프로그램이 이미 쓰고 있어요. 다른 조합을 골라 주세요.",
    hotkey_need_mod: "Ctrl, Alt, Win 중 하나와 함께 눌러 주세요.",
    hotkey_turn_off: "끄기",
    save: "저장",
    cancel: "취소",
    drives: "드라이브",
    local_disk: "로컬 디스크",
    usb_drive: "USB 드라이브",
    filter_title: "필터",
    filter_ext: "확장자",
    filter_path: "경로",
    filter_size: "크기",
    filter_date: "수정한 날짜",
    filter_exclude: "제외",
    hint_ext: "pdf · docx;xlsx",
    hint_path: "문서 · Program Files",
    hint_size: ">100mb · <1kb · 10mb..1gb",
    hint_date: "오늘 · 어제 · 7일 · 2026-12 · >2026-01-01",
    hint_exclude: "이 단어가 들어간 이름은 빼요",
    filter_enter: "값을 입력하고 Enter",
    filter_kind: "종류",
    filter_type: "파일·폴더만",
    hint_kind: "이미지 · 문서 · 동영상 · 음악 · 압축 · 프로그램 · 코드",
    hint_type: "파일 · 폴더",
    filter_dupe: "중복 파일",
    hint_dupe: "이름과 크기가 같은 파일만",
    preset_dates: "오늘|어제|최근 7일|최근 30일|올해",
    preset_sizes: "1MB 이상|100MB 이상|1GB 이상|빈 파일",
    preset_custom: "직접 입력",
};

const EN: Text = Text {
    search: "Search  (type / to filter by extension, path, size or date)",
    all_files: "All files",
    light: "Light",
    dark: "Dark",
    follow_system: "Use system setting",
    details: "Details",
    sniffing: "Sniffing out your files",
    what_to_find: "What shall we fetch?",
    select_for_details: "Select an item to see its details.",
    kind: "Type",
    size: "Size",
    location: "Location",
    modified: "Date modified",
    name: "Name",
    path: "Path",
    properties: "Properties",
    live_on: "live updates on",
    live_off: "live updates off",
    rescan: "Index again",
    restart_admin: "Restart as administrator",
    open_location: "Open file locat&ion",
    folder: "File folder",
    file: "File",
    nothing_found: "Sniff… no scent of that",
    nothing_found_hint: "Try another name or a shorter word.",
    language: "Language",
    tray_open: "Open Spotty",
    tray_keep_running: "Keep running when closed",
    tray_autostart: "Start with Windows",
    tray_quit: "Quit",
    tray_hotkey: "Hotkey…",
    hotkey_title: "Global hotkey",
    hotkey_desc: "Press it anywhere to bring Spotty to the front.",
    hotkey_press: "Press the keys you want to use.",
    hotkey_off: "None",
    hotkey_taken: "Another program already uses it. Please pick another combination.",
    hotkey_need_mod: "Hold Ctrl, Alt or Win with it.",
    hotkey_turn_off: "Turn off",
    save: "Save",
    cancel: "Cancel",
    drives: "Drives",
    local_disk: "Local Disk",
    usb_drive: "USB Drive",
    filter_title: "Filters",
    filter_ext: "Extension",
    filter_path: "Path",
    filter_size: "Size",
    filter_date: "Date modified",
    filter_exclude: "Exclude",
    hint_ext: "pdf · docx;xlsx",
    hint_path: "documents · Program Files",
    hint_size: ">100mb · <1kb · 10mb..1gb",
    hint_date: "today · yesterday · 7d · 2026-12 · >2026-01-01",
    hint_exclude: "leave out names with this word",
    filter_enter: "Type a value, then Enter",
    filter_kind: "Kind",
    filter_type: "Files or folders",
    hint_kind: "image · document · video · audio · archive · program · code",
    hint_type: "file · folder",
    filter_dupe: "Duplicates",
    hint_dupe: "files sharing a name and size",
    preset_dates: "Today|Yesterday|Last 7 days|Last 30 days|This year",
    preset_sizes: "1 MB or more|100 MB or more|1 GB or more|Empty",
    preset_custom: "Or type",
};

const JA: Text = Text {
    search: "検索  ( / で拡張子・パス・サイズ・日付で絞り込み)",
    all_files: "すべてのファイル",
    light: "ライト",
    dark: "ダーク",
    follow_system: "システム設定に従う",
    details: "詳細",
    sniffing: "クンクン、ファイルのにおいを探索中",
    what_to_find: "何を探しましょうか？",
    select_for_details: "項目を選択すると詳細が表示されます。",
    kind: "種類",
    size: "サイズ",
    location: "場所",
    modified: "更新日時",
    name: "名前",
    path: "パス",
    properties: "プロパティ",
    live_on: "リアルタイム更新中",
    live_off: "リアルタイム更新オフ",
    rescan: "再インデックス",
    restart_admin: "管理者として再起動",
    open_location: "ファイルの場所を開く(&I)",
    folder: "ファイル フォルダー",
    file: "ファイル",
    nothing_found: "クンクン… においが見つかりません",
    nothing_found_hint: "別の名前や短い言葉で探してみてください。",
    language: "言語",
    tray_open: "開く",
    tray_keep_running: "閉じても実行を続ける",
    tray_autostart: "Windows の起動時に実行",
    tray_quit: "終了",
    tray_hotkey: "ショートカット設定…",
    hotkey_title: "グローバル ショートカット",
    hotkey_desc: "どこで押しても Spotty が前面に表示されます。",
    hotkey_press: "使いたいキーの組み合わせを押してください。",
    hotkey_off: "なし",
    hotkey_taken: "他のプログラムが使用中です。別の組み合わせを選んでください。",
    hotkey_need_mod: "Ctrl、Alt、Win のいずれかと一緒に押してください。",
    hotkey_turn_off: "オフにする",
    save: "保存",
    cancel: "キャンセル",
    drives: "ドライブ",
    local_disk: "ローカル ディスク",
    usb_drive: "USB ドライブ",
    filter_title: "フィルター",
    filter_ext: "拡張子",
    filter_path: "パス",
    filter_size: "サイズ",
    filter_date: "更新日時",
    filter_exclude: "除外",
    hint_ext: "pdf · docx;xlsx",
    hint_path: "documents · Program Files",
    hint_size: ">100mb · <1kb · 10mb..1gb",
    hint_date: "today · yesterday · 7d · 2026-12 · >2026-01-01",
    hint_exclude: "この語を含む名前を除く",
    filter_enter: "値を入力して Enter",
    filter_kind: "種類",
    filter_type: "ファイル/フォルダー",
    hint_kind: "画像 · 文書 · 動画 · 音楽 · 圧縮 · プログラム · コード",
    hint_type: "ファイル · フォルダー",
    filter_dupe: "重複ファイル",
    hint_dupe: "名前とサイズが同じファイル",
    preset_dates: "今日|昨日|過去7日|過去30日|今年",
    preset_sizes: "1 MB以上|100 MB以上|1 GB以上|空のファイル",
    preset_custom: "直接入力",
};

const ZH: Text = Text {
    search: "搜索  (输入 / 按扩展名、路径、大小或日期筛选)",
    all_files: "所有文件",
    light: "浅色",
    dark: "深色",
    follow_system: "跟随系统设置",
    details: "详细信息",
    sniffing: "嗅嗅，正在寻找文件",
    what_to_find: "想找点什么？",
    select_for_details: "选择一个项目以查看详细信息。",
    kind: "类型",
    size: "大小",
    location: "位置",
    modified: "修改日期",
    name: "名称",
    path: "路径",
    properties: "属性",
    live_on: "实时更新中",
    live_off: "实时更新已关闭",
    rescan: "重新索引",
    restart_admin: "以管理员身份重新启动",
    open_location: "打开文件所在的位置(&I)",
    folder: "文件夹",
    file: "文件",
    nothing_found: "嗅嗅……什么气味都没有",
    nothing_found_hint: "试试别的名称或更短的词。",
    language: "语言",
    tray_open: "打开",
    tray_keep_running: "关闭窗口后继续运行",
    tray_autostart: "开机时启动",
    tray_quit: "退出",
    tray_hotkey: "快捷键设置…",
    hotkey_title: "全局快捷键",
    hotkey_desc: "在任何地方按下即可将 Spotty 调到前台。",
    hotkey_press: "请按下想要使用的组合键。",
    hotkey_off: "无",
    hotkey_taken: "已被其他程序占用，请换一个组合。",
    hotkey_need_mod: "请同时按住 Ctrl、Alt 或 Win。",
    hotkey_turn_off: "关闭",
    save: "保存",
    cancel: "取消",
    drives: "驱动器",
    local_disk: "本地磁盘",
    usb_drive: "U 盘",
    filter_title: "筛选",
    filter_ext: "扩展名",
    filter_path: "路径",
    filter_size: "大小",
    filter_date: "修改日期",
    filter_exclude: "排除",
    hint_ext: "pdf · docx;xlsx",
    hint_path: "documents · Program Files",
    hint_size: ">100mb · <1kb · 10mb..1gb",
    hint_date: "today · yesterday · 7d · 2026-12 · >2026-01-01",
    hint_exclude: "排除包含此词的名称",
    filter_enter: "输入值后按 Enter",
    filter_kind: "类型",
    filter_type: "文件或文件夹",
    hint_kind: "图片 · 文档 · 视频 · 音乐 · 压缩 · 程序 · 代码",
    hint_type: "文件 · 文件夹",
    filter_dupe: "重复文件",
    hint_dupe: "名称和大小相同的文件",
    preset_dates: "今天|昨天|最近 7 天|最近 30 天|今年",
    preset_sizes: "1 MB 以上|100 MB 以上|1 GB 以上|空文件",
    preset_custom: "或直接输入",
};

/// The current language's strings.
pub fn t() -> &'static Text {
    match lang() {
        Lang::Ko => &KO,
        Lang::En => &EN,
        Lang::Ja => &JA,
        Lang::Zh => &ZH,
    }
}

// ---- Strings with numbers in them.

/// "1,234개 찾음" / "1,234 found"
pub fn found(n: usize) -> String {
    let n = group(n);
    match lang() {
        Lang::Ko => format!("{n}개 찾음"),
        Lang::En => format!("{n} found"),
        Lang::Ja => format!("{n} 件見つかりました"),
        Lang::Zh => format!("已找到 {n} 个"),
    }
}

/// "1,234개 항목" / "1,234 items"
pub fn items(n: usize) -> String {
    let g = group(n);
    match lang() {
        Lang::Ko => format!("{g}개 항목"),
        Lang::En if n == 1 => "1 item".into(),
        Lang::En => format!("{g} items"),
        Lang::Ja => format!("{g} 個の項目"),
        Lang::Zh => format!("{g} 个项目"),
    }
}

/// "3개 항목 선택함" / "3 items selected"
pub fn selected(n: usize) -> String {
    let g = group(n);
    match lang() {
        Lang::Ko => format!("{g}개 항목 선택함"),
        Lang::En if n == 1 => "1 item selected".into(),
        Lang::En => format!("{g} items selected"),
        Lang::Ja => format!("{g} 個の項目を選択"),
        Lang::Zh => format!("已选择 {g} 个项目"),
    }
}

/// "파일 3개 · 1.20 MB" / "3 files · 1.20 MB"
pub fn files_total(n: usize, size: &str) -> String {
    let g = group(n);
    match lang() {
        Lang::Ko => format!("파일 {g}개 · {size}"),
        Lang::En if n == 1 => format!("1 file · {size}"),
        Lang::En => format!("{g} files · {size}"),
        Lang::Ja => format!("ファイル {g} 個 · {size}"),
        Lang::Zh => format!("{g} 个文件 · {size}"),
    }
}

/// "색인 중… 1,234" / "Indexing… 1,234"
pub fn indexing(n: usize) -> String {
    let g = group(n);
    match lang() {
        Lang::Ko => format!("색인 중… {g}"),
        Lang::En => format!("Indexing… {g}"),
        Lang::Ja => format!("インデックス作成中… {g}"),
        Lang::Zh => format!("正在索引… {g}"),
    }
}

/// "전체 1,234개" / "1,234 in total"
pub fn total(n: usize) -> String {
    let g = group(n);
    match lang() {
        Lang::Ko => format!("전체 {g}개"),
        Lang::En => format!("{g} in total"),
        Lang::Ja => format!("全 {g} 件"),
        Lang::Zh => format!("共 {g} 个"),
    }
}

/// "TXT 파일" / "TXT File"
pub fn ext_file(ext: &str) -> String {
    let ext = ext.to_uppercase();
    match lang() {
        Lang::Ko => format!("{ext} 파일"),
        Lang::En => format!("{ext} File"),
        Lang::Ja => format!("{ext} ファイル"),
        Lang::Zh => format!("{ext} 文件"),
    }
}

/// The time part of a date, as Explorer shows it in each language.
pub fn clock(pm: bool, hour12: u32, hour24: u32, minute: u32) -> String {
    match lang() {
        Lang::Ko => format!("{} {hour12}:{minute:02}", if pm { "오후" } else { "오전" }),
        Lang::En => format!("{hour12}:{minute:02} {}", if pm { "PM" } else { "AM" }),
        Lang::Ja | Lang::Zh => format!("{hour24}:{minute:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::Lang;

    #[test]
    fn locales_map_to_languages() {
        assert_eq!(Lang::from_locale("ko-KR"), Some(Lang::Ko));
        assert_eq!(Lang::from_locale("en_US.UTF-8"), Some(Lang::En));
        assert_eq!(Lang::from_locale("ja-JP"), Some(Lang::Ja));
        assert_eq!(Lang::from_locale("zh-Hans-CN"), Some(Lang::Zh));
        assert_eq!(Lang::from_locale("zh-CN"), Some(Lang::Zh));
        assert_eq!(Lang::from_locale("fr-FR"), None);
    }
}
