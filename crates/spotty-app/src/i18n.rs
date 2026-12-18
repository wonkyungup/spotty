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
        let primary = name.split(['-', '_', '.']).next().unwrap_or("").to_ascii_lowercase();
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
    let lang = saved.or_else(|| system_locale().and_then(|l| Lang::from_locale(&l))).unwrap_or(Lang::En);
    store(lang);
}

/// Switches language and remembers the choice for the next launch.
pub fn set(lang: Lang) {
    store(lang);
    crate::settings::update(|s| s.lang = Some(lang.code().to_string()));
}

pub(crate) fn store(lang: Lang) {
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

/// Every fixed string the UI shows. Some are only shown on Windows for
/// now (hotkey dialog, notification area, drive button), some only on
/// macOS (Full Disk Access).
#[allow(dead_code)]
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
    pub tray_about: &'static str,
    pub about_title: &'static str,
    pub about_version: &'static str,
    pub about_tagline: &'static str,
    pub about_license: &'static str,
    pub about_releases: &'static str,
    pub about_close: &'static str,
    pub hotkey_title: &'static str,
    pub hotkey_desc: &'static str,
    pub hotkey_press: &'static str,
    pub hotkey_off: &'static str,
    pub hotkey_taken: &'static str,
    pub hotkey_need_mod: &'static str,
    pub hotkey_turn_off: &'static str,
    pub save: &'static str,
    pub cancel: &'static str,
    pub filter_title: &'static str,
    /// The `/` menu's last item: reads every drive again (as F5 does).
    pub reload: &'static str,
    pub reload_hint: &'static str,
    pub filter_ext: &'static str,
    pub filter_path: &'static str,
    pub filter_size: &'static str,
    pub filter_date: &'static str,
    pub filter_type: &'static str,
    pub filter_enter: &'static str,
    pub filter_kind: &'static str,
    /// How a filter's values are written: a line saying what it does,
    /// then `example|meaning` lines.
    pub help_kind: &'static str,
    pub help_ext: &'static str,
    pub help_path: &'static str,
    pub help_size: &'static str,
    pub help_date: &'static str,
    pub help_type: &'static str,
    /// Under a filter being written: its value will do, or will not.
    pub filter_add: &'static str,
    pub filter_bad: &'static str,
    /// Full Disk Access (macOS). `{app}` is the app to turn on.
    pub perm_title: &'static str,
    pub perm_why: &'static str,
    /// One step per line.
    pub perm_steps: &'static str,
    pub perm_open: &'static str,
    pub perm_restart: &'static str,
    pub perm_restart_hint: &'static str,
    pub perm_waiting: &'static str,
    pub perm_quit: &'static str,
    /// The app to turn on, when it is not known which terminal started Spotty.
    pub perm_terminal: &'static str,
    /// The right-click menu on macOS.
    pub mac_open: &'static str,
    pub mac_open_with: &'static str,
    pub mac_default_app: &'static str,
    pub mac_reveal: &'static str,
    pub mac_get_info: &'static str,
    pub mac_copy_path: &'static str,
    pub mac_trash: &'static str,
    pub mac_autostart: &'static str,
    pub mac_hide: &'static str,
    pub mac_hide_others: &'static str,
    pub mac_show_all: &'static str,
    pub mac_quit: &'static str,
    pub mac_hotkey_need_mod: &'static str,
}

const KO: Text = Text {
    search: "검색  ( cd;test 처럼 ; 로 이어서 좁히기 · / 를 입력하면 확장자·경로·크기·날짜로 거를 수 있어요)",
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
    tray_about: "Spotty 정보",
    about_title: "정보",
    about_version: "버전",
    about_tagline: "컴퓨터 속 파일을 이름으로 순식간에 찾아줘요.",
    about_license: "무료 오픈소스 · GPL v3",
    about_releases: "새 버전 확인",
    about_close: "닫기",
    hotkey_title: "전역 단축키",
    hotkey_desc: "어디서든 이 키를 누르면 Spotty가 앞으로 나와요.",
    hotkey_press: "원하는 키 조합을 누르세요.",
    hotkey_off: "없음",
    hotkey_taken: "다른 프로그램이 이미 쓰고 있어요. 다른 조합을 골라 주세요.",
    hotkey_need_mod: "Ctrl, Alt, Win 중 하나와 함께 눌러 주세요.",
    hotkey_turn_off: "끄기",
    save: "저장",
    cancel: "취소",
    filter_title: "필터",
    reload: "새로고침",
    reload_hint: "인덱스 재조회",
    filter_ext: "확장자",
    filter_path: "경로",
    filter_size: "크기",
    filter_date: "수정한 날짜",
    filter_type: "유형",
    filter_enter: "값을 입력하고 Enter",
    filter_kind: "종류",
    help_kind: "파일 종류로 찾아요. 종류마다 확장자를 묶어 두었어요.\nkind:image|사진·그림 — jpg, png, gif, heic, webp, psd 등\nkind:document|문서 — pdf, docx, xlsx, pptx, hwp, txt 등\nkind:video|동영상 — mp4, mkv, avi, mov 등\nkind:audio|음악 — mp3, wav, flac, m4a 등\nkind:archive|압축 파일 — zip, rar, 7z, iso 등\nkind:program|프로그램 — exe, msi, bat, lnk 등\nkind:code|소스 코드 — rs, py, js, html, json 등\nkind:image;video|사진 또는 동영상 (; 로 여러 개, 띄어쓰기 없이)",
    help_ext: "확장자로 찾아요. 점(.) 없이 써요.\next:pdf|확장자가 pdf인 파일\next:exe;pdf|exe 또는 pdf (; 로 여러 개, 띄어쓰기 없이)",
    help_path: "전체 경로(폴더와 이름)에 이 글자가 들어간 파일과 폴더를 찾아요.\npath:downloads|경로에 downloads가 들어간 것\npath:\"program files\"|띄어쓰기가 있으면 따옴표로 감싸요\npath:src\\main|경로에 src\\main이 들어간 것 (\\ 와 / 모두 돼요)",
    help_size: "파일 크기로 찾아요. 폴더는 빠져요. 단위: kb, mb, gb, tb (1kb = 1024바이트)\nsize:>100mb|100MB보다 큰 파일\nsize:<1kb|1KB보다 작은 파일\nsize:100mb|100MB 이상 (부등호가 없으면 '이상')\nsize:10mb..1gb|10MB 이상 1GB 이하\nsize:empty|크기가 0인 빈 파일",
    help_date: "마지막으로 수정한 날짜로 찾아요.\ndm:today|오늘 수정한 것\ndm:yesterday|어제 수정한 것\ndm:7d|최근 7일 (d 일, w 주, m 달, y 년: 2w, 3m, 1y)\ndm:2026-12-01|그날 하루\ndm:2026-12|그달 한 달\ndm:2026|그해 1년\ndm:>=2026-01-01|그날부터 지금까지\ndm:2025..2026-03|2025년 1월부터 2026년 3월 말까지",
    help_type: "파일만, 또는 폴더만 보여요.\ntype:file|파일만\ntype:folder|폴더만",
    filter_add: "Enter를 누르면 추가돼요",
    filter_bad: "알 수 없는 값이에요. 아래 예시처럼 써 주세요",
    perm_title: "전체 디스크 접근 권한이 필요해요",
    perm_why: "Spotty는 Mac에 있는 모든 파일의 이름을 찾아야 해서, 이 권한이 없으면 시작할 수 없어요. 파일 내용은 읽지 않고 이름·크기·날짜만 이 Mac 안에 보관하며, 아무것도 밖으로 보내지 않아요.",
    perm_steps: "1. 아래 [시스템 설정 열기]를 누르세요.\n2. 개인정보 보호 및 보안 › 전체 디스크 접근 권한에서 {app}을(를) 켜세요.\n    목록에 없으면 + 를 눌러 추가하세요.\n3. 켜면 이 창이 저절로 닫히고 색인을 시작해요.",
    perm_open: "시스템 설정 열기",
    perm_restart: "다시 시작",
    perm_restart_hint: "켰는데도 이 창이 그대로라면 눌러 주세요",
    perm_waiting: "허용하기를 기다리는 중…",
    perm_quit: "종료",
    perm_terminal: "Spotty를 실행한 터미널",
    mac_open: "열기",
    mac_open_with: "다음으로 열기",
    mac_default_app: "기본",
    mac_reveal: "폴더 위치 열기",
    mac_get_info: "정보 가져오기",
    mac_copy_path: "경로 복사",
    mac_trash: "휴지통으로 이동",
    mac_autostart: "로그인 시 실행",
    mac_hide: "Spotty 가리기",
    mac_hide_others: "기타 가리기",
    mac_show_all: "모두 보기",
    mac_quit: "Spotty 종료",
    mac_hotkey_need_mod: "⌃, ⌥, ⌘ 중 하나와 함께 눌러 주세요.",
};

const EN: Text = Text {
    search: "Search  (narrow step by step with ; like cd;test · type / to filter by extension, path, size or date)",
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
    tray_about: "About Spotty",
    about_title: "About",
    about_version: "Version",
    about_tagline: "Finds any file on your computer by name, instantly.",
    about_license: "Free and open source · GPL v3",
    about_releases: "Check for updates",
    about_close: "Close",
    hotkey_title: "Global hotkey",
    hotkey_desc: "Press it anywhere to bring Spotty to the front.",
    hotkey_press: "Press the keys you want to use.",
    hotkey_off: "None",
    hotkey_taken: "Another program already uses it. Please pick another combination.",
    hotkey_need_mod: "Hold Ctrl, Alt or Win with it.",
    hotkey_turn_off: "Turn off",
    save: "Save",
    cancel: "Cancel",
    filter_title: "Filters",
    reload: "Refresh",
    reload_hint: "Read the index again",
    filter_ext: "Extension",
    filter_path: "Path",
    filter_size: "Size",
    filter_date: "Date modified",
    filter_type: "Type",
    filter_enter: "Type a value, then Enter",
    filter_kind: "Kind",
    help_kind: "Files of a kind: each kind groups its extensions.\nkind:image|pictures: jpg, png, gif, heic, webp, psd…\nkind:document|documents: pdf, docx, xlsx, pptx, txt…\nkind:video|videos: mp4, mkv, avi, mov…\nkind:audio|music: mp3, wav, flac, m4a…\nkind:archive|archives: zip, rar, 7z, iso…\nkind:program|programs: exe, msi, bat, lnk…\nkind:code|source code: rs, py, js, html, json…\nkind:image;video|pictures or videos (join with ;, no spaces)",
    help_ext: "Files by extension, written without the dot.\next:pdf|files ending in .pdf\next:exe;pdf|exe or pdf (join with ;, no spaces)",
    help_path: "Files and folders whose full path (folders and name) contains this text.\npath:downloads|paths containing \"downloads\"\npath:\"program files\"|put text with spaces in quotes\npath:src\\main|paths containing src\\main (\\ or /)",
    help_size: "By file size; folders are left out. Units: kb, mb, gb, tb (1 kb = 1024 bytes)\nsize:>100mb|bigger than 100 MB\nsize:<1kb|smaller than 1 KB\nsize:100mb|100 MB or more (no sign means \"or more\")\nsize:10mb..1gb|from 10 MB to 1 GB\nsize:empty|empty files (0 bytes)",
    help_date: "By the date it was last changed.\ndm:today|changed today\ndm:yesterday|changed yesterday\ndm:7d|the last 7 days (d days, w weeks, m months, y years: 2w, 3m, 1y)\ndm:2026-12-01|that day\ndm:2026-12|that month\ndm:2026|that year\ndm:>=2026-01-01|from that day on\ndm:2025..2026-03|from January 2025 to the end of March 2026",
    help_type: "Only files, or only folders.\ntype:file|files only\ntype:folder|folders only",
    filter_add: "Press Enter to add it",
    filter_bad: "Not a value this filter knows: write it like the examples",
    perm_title: "Spotty needs Full Disk Access",
    perm_why: "Spotty finds every file on your Mac by name, so it cannot start without this permission. It never reads what is in your files: only names, sizes and dates are kept, on this Mac, and nothing is sent anywhere.",
    perm_steps: "1. Click Open System Settings below.\n2. In Privacy & Security › Full Disk Access, turn on {app}.\n    If it is not in the list, click + to add it.\n3. Once it is on, this window closes by itself and indexing starts.",
    perm_open: "Open System Settings",
    perm_restart: "Restart",
    perm_restart_hint: "If this window stays after you turned it on, click here",
    perm_waiting: "Waiting for permission…",
    perm_quit: "Quit",
    perm_terminal: "the terminal that started Spotty",
    mac_open: "Open",
    mac_open_with: "Open With",
    mac_default_app: "default",
    mac_reveal: "Open Folder Location",
    mac_get_info: "Get Info",
    mac_copy_path: "Copy Path",
    mac_trash: "Move to Trash",
    mac_autostart: "Open at Login",
    mac_hide: "Hide Spotty",
    mac_hide_others: "Hide Others",
    mac_show_all: "Show All",
    mac_quit: "Quit Spotty",
    mac_hotkey_need_mod: "Hold ⌃, ⌥ or ⌘ with it.",
};

const JA: Text = Text {
    search: "検索  ( cd;test のように ; で続けて絞り込み · / で拡張子・パス・サイズ・日付で絞り込み)",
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
    tray_about: "Spotty について",
    about_title: "情報",
    about_version: "バージョン",
    about_tagline: "PC 内のファイルを名前で一瞬で見つけます。",
    about_license: "無料のオープンソース · GPL v3",
    about_releases: "新しいバージョンを確認",
    about_close: "閉じる",
    hotkey_title: "グローバル ショートカット",
    hotkey_desc: "どこで押しても Spotty が前面に表示されます。",
    hotkey_press: "使いたいキーの組み合わせを押してください。",
    hotkey_off: "なし",
    hotkey_taken: "他のプログラムが使用中です。別の組み合わせを選んでください。",
    hotkey_need_mod: "Ctrl、Alt、Win のいずれかと一緒に押してください。",
    hotkey_turn_off: "オフにする",
    save: "保存",
    cancel: "キャンセル",
    filter_title: "フィルター",
    reload: "最新の情報に更新",
    reload_hint: "インデックスを再取得",
    filter_ext: "拡張子",
    filter_path: "パス",
    filter_size: "サイズ",
    filter_date: "更新日時",
    filter_type: "タイプ",
    filter_enter: "値を入力して Enter",
    filter_kind: "種類",
    help_kind: "ファイルの種類で探します。種類ごとに拡張子をまとめています。\nkind:image|画像 — jpg, png, gif, heic, webp, psd など\nkind:document|文書 — pdf, docx, xlsx, pptx, txt など\nkind:video|動画 — mp4, mkv, avi, mov など\nkind:audio|音楽 — mp3, wav, flac, m4a など\nkind:archive|圧縮ファイル — zip, rar, 7z, iso など\nkind:program|プログラム — exe, msi, bat, lnk など\nkind:code|ソースコード — rs, py, js, html, json など\nkind:image;video|画像または動画 (; でつなぐ、スペースなし)",
    help_ext: "拡張子で探します。ドット (.) なしで書きます。\next:pdf|拡張子が pdf のファイル\next:exe;pdf|exe または pdf (; でつなぐ、スペースなし)",
    help_path: "フルパス (フォルダーと名前) にこの文字を含むファイルとフォルダーを探します。\npath:downloads|パスに downloads を含む\npath:\"program files\"|スペースがあれば引用符で囲みます\npath:src\\main|パスに src\\main を含む (\\ も / も可)",
    help_size: "ファイルサイズで探します。フォルダーは除きます。単位: kb, mb, gb, tb (1kb = 1024 バイト)\nsize:>100mb|100 MB より大きい\nsize:<1kb|1 KB より小さい\nsize:100mb|100 MB 以上 (記号なしは「以上」)\nsize:10mb..1gb|10 MB 以上 1 GB 以下\nsize:empty|サイズ 0 の空ファイル",
    help_date: "最終更新日で探します。\ndm:today|今日更新\ndm:yesterday|昨日更新\ndm:7d|過去 7 日 (d 日, w 週, m 月, y 年: 2w, 3m, 1y)\ndm:2026-12-01|その日\ndm:2026-12|その月\ndm:2026|その年\ndm:>=2026-01-01|その日から今まで\ndm:2025..2026-03|2025 年 1 月から 2026 年 3 月末まで",
    help_type: "ファイルだけ、またはフォルダーだけを表示します。\ntype:file|ファイルのみ\ntype:folder|フォルダーのみ",
    filter_add: "Enter で追加",
    filter_bad: "この値は使えません。例のように書いてください",
    perm_title: "フルディスクアクセスが必要です",
    perm_why: "Spotty は Mac 上のすべてのファイルを名前で探すため、この権限がないと開始できません。ファイルの中身は読まず、名前・サイズ・日付だけをこの Mac の中に保存し、外部には何も送りません。",
    perm_steps: "1. 下の［システム設定を開く］をクリックします。\n2. プライバシーとセキュリティ › フルディスクアクセスで {app} をオンにします。\n    一覧にない場合は + をクリックして追加します。\n3. オンにするとこのウインドウは自動で閉じ、インデックス作成が始まります。",
    perm_open: "システム設定を開く",
    perm_restart: "再起動",
    perm_restart_hint: "オンにしてもこのウインドウが閉じない場合はクリックしてください",
    perm_waiting: "許可を待っています…",
    perm_quit: "終了",
    perm_terminal: "Spotty を起動したターミナル",
    mac_open: "開く",
    mac_open_with: "このアプリケーションで開く",
    mac_default_app: "デフォルト",
    mac_reveal: "フォルダの場所を開く",
    mac_get_info: "情報を見る",
    mac_copy_path: "パスをコピー",
    mac_trash: "ゴミ箱に入れる",
    mac_autostart: "ログイン時に開く",
    mac_hide: "Spotty を隠す",
    mac_hide_others: "ほかを隠す",
    mac_show_all: "すべてを表示",
    mac_quit: "Spotty を終了",
    mac_hotkey_need_mod: "⌃、⌥、⌘ のいずれかと一緒に押してください。",
};

const ZH: Text = Text {
    search: "搜索  (像 cd;test 这样用 ; 逐步缩小 · 输入 / 按扩展名、路径、大小或日期筛选)",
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
    tray_about: "关于 Spotty",
    about_title: "关于",
    about_version: "版本",
    about_tagline: "按文件名，瞬间找到电脑里的任何文件。",
    about_license: "免费开源软件 · GPL v3",
    about_releases: "检查新版本",
    about_close: "关闭",
    hotkey_title: "全局快捷键",
    hotkey_desc: "在任何地方按下即可将 Spotty 调到前台。",
    hotkey_press: "请按下想要使用的组合键。",
    hotkey_off: "无",
    hotkey_taken: "已被其他程序占用，请换一个组合。",
    hotkey_need_mod: "请同时按住 Ctrl、Alt 或 Win。",
    hotkey_turn_off: "关闭",
    save: "保存",
    cancel: "取消",
    filter_title: "筛选",
    reload: "刷新",
    reload_hint: "重新读取索引",
    filter_ext: "扩展名",
    filter_path: "路径",
    filter_size: "大小",
    filter_date: "修改日期",
    filter_type: "文件或文件夹",
    filter_enter: "输入值后按 Enter",
    filter_kind: "类型",
    help_kind: "按文件类型查找，每种类型包含一组扩展名。\nkind:image|图片：jpg, png, gif, heic, webp, psd 等\nkind:document|文档：pdf, docx, xlsx, pptx, txt 等\nkind:video|视频：mp4, mkv, avi, mov 等\nkind:audio|音乐：mp3, wav, flac, m4a 等\nkind:archive|压缩文件：zip, rar, 7z, iso 等\nkind:program|程序：exe, msi, bat, lnk 等\nkind:code|源代码：rs, py, js, html, json 等\nkind:image;video|图片或视频（用 ; 连接，不加空格）",
    help_ext: "按扩展名查找，不带点 (.)。\next:pdf|扩展名为 pdf 的文件\next:exe;pdf|exe 或 pdf（用 ; 连接，不加空格）",
    help_path: "查找完整路径（文件夹和名称）包含此文字的文件和文件夹。\npath:downloads|路径包含 downloads\npath:\"program files\"|含空格时加引号\npath:src\\main|路径包含 src\\main（\\ 或 / 均可）",
    help_size: "按文件大小查找，不含文件夹。单位：kb, mb, gb, tb（1kb = 1024 字节）\nsize:>100mb|大于 100 MB\nsize:<1kb|小于 1 KB\nsize:100mb|100 MB 及以上（不写符号即“及以上”）\nsize:10mb..1gb|10 MB 到 1 GB\nsize:empty|大小为 0 的空文件",
    help_date: "按最后修改日期查找。\ndm:today|今天修改\ndm:yesterday|昨天修改\ndm:7d|最近 7 天（d 天, w 周, m 月, y 年：2w, 3m, 1y）\ndm:2026-12-01|当天\ndm:2026-12|当月\ndm:2026|当年\ndm:>=2026-01-01|从该日至今\ndm:2025..2026-03|2025 年 1 月至 2026 年 3 月底",
    help_type: "只显示文件，或只显示文件夹。\ntype:file|仅文件\ntype:folder|仅文件夹",
    filter_add: "按 Enter 添加",
    filter_bad: "无法识别该值，请按示例书写",
    perm_title: "需要完全磁盘访问权限",
    perm_why: "Spotty 需要按名称查找 Mac 上的所有文件，没有此权限就无法开始。它不会读取文件内容，只在这台 Mac 上保存名称、大小和日期，不会向外发送任何内容。",
    perm_steps: "1. 点按下方的“打开系统设置”。\n2. 在“隐私与安全性 › 完全磁盘访问权限”中打开 {app}。\n    如果列表中没有，点按 + 添加。\n3. 打开后此窗口会自动关闭并开始建立索引。",
    perm_open: "打开系统设置",
    perm_restart: "重新启动",
    perm_restart_hint: "如果打开后此窗口仍未关闭，请点按此处",
    perm_waiting: "正在等待授权…",
    perm_quit: "退出",
    perm_terminal: "启动 Spotty 的终端",
    mac_open: "打开",
    mac_open_with: "打开方式",
    mac_default_app: "默认",
    mac_reveal: "打开文件夹位置",
    mac_get_info: "显示简介",
    mac_copy_path: "拷贝路径",
    mac_trash: "移到废纸篓",
    mac_autostart: "登录时打开",
    mac_hide: "隐藏 Spotty",
    mac_hide_others: "隐藏其他",
    mac_show_all: "全部显示",
    mac_quit: "退出 Spotty",
    mac_hotkey_need_mod: "请同时按住 ⌃、⌥ 或 ⌘。",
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

/// "C: 드라이브 읽는 중…" / "Reading drive C:…"
pub fn reading_drive(letter: char) -> String {
    match lang() {
        Lang::Ko => format!("{letter}: 드라이브 읽는 중…"),
        Lang::En => format!("Reading drive {letter}:…"),
        Lang::Ja => format!("{letter}: ドライブを読み込み中…"),
        Lang::Zh => format!("正在读取 {letter}: 驱动器…"),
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
