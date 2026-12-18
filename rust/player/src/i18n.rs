//! 界面语言（i18n）。
//!
//! 做法刻意朴素：**键就是中文原文**，`tr("任务中心")` 在别的语言下换成译文，
//! 找不到译文就原样回退中文。这样界面里没翻译的角落不会变成 key 乱码，
//! 翻译表也能一条一条往上加。
//!
//! 语言清单只放系统字体一定扛得住的主力语言（中 / 英 / 日 / 韩 / 俄 /
//! 法 / 德 / 西 / 葡 / 意 / 波斯）。波斯语是右到左文字，但画字的两条路
//! （egui 与设置菜单的 GDI）都只按从左到右排、也不做阿拉伯字母连写整形，
//! 所以 `tr()` 对波斯语先把句子转成「呈现形 + 视觉顺序」再交出去——
//! 见 `visual()` 的注释。
//!
//! 默认「跟随系统」：读 Windows 的 UI 语言 id，认不出就用英文。

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// （code, 该语言自己的写法）。顺序 = 语言菜单里的顺序，中文永远第一。
pub const LANGS: [(&str, &str); 11] = [
    ("zh", "简体中文"),
    ("en", "English"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("ru", "Русский"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("pt", "Português"),
    ("it", "Italiano"),
    ("fa", "فارسی"),
];

/// 波斯语在 LANGS 里的下标：只有它要额外做 RTL 视觉化
const FA: usize = 10;

static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// 语言在 `LANGS` 里的下标（认不出就是 0 = 中文）
pub fn index(code: &str) -> usize {
    LANGS.iter().position(|(c, _)| *c == code).unwrap_or(0)
}

pub fn code_at(i: usize) -> &'static str {
    LANGS.get(i).map(|(c, _)| *c).unwrap_or("zh")
}

/// 语言自己怎么称呼自己（语言列表里永远用本语言显示）
pub fn native_name(i: usize) -> &'static str {
    LANGS.get(i).map(|(_, n)| *n).unwrap_or("简体中文")
}

/// 语言清单里要画的那份名字：右到左文字要转成呈现形 + 视觉顺序，
/// 否则列表里自己那一行会读反（egui 与 GDI 都不做 bidi）。
pub fn display_name(i: usize) -> &'static str {
    let name = native_name(i);
    if i == FA {
        visual(name)
    } else {
        name
    }
}

/// 把偏好值（`auto` 或某个 code）解成实际语言
pub fn resolve(pref: &str) -> &'static str {
    if pref.is_empty() || pref == "auto" {
        system_code()
    } else {
        code_at(index(pref))
    }
}

pub fn set_current(code: &str) {
    CURRENT.store(index(code), Ordering::Relaxed);
}

pub fn current() -> &'static str {
    code_at(CURRENT.load(Ordering::Relaxed))
}

pub fn current_index() -> usize {
    CURRENT.load(Ordering::Relaxed)
}

/// 系统界面语言。Windows 读 UI LANGID，其它平台看环境变量。
fn system_code() -> &'static str {
    #[cfg(windows)]
    unsafe {
        // kernel32!GetUserDefaultUILanguage：比读环境变量靠得住，
        // 中文系统上 LANG/LC_ALL 往往是空的。
        let id = crate::win32::GetUserDefaultUILanguage();
        let primary = (id & 0x03FF) as u32;
        return match primary {
            0x04 => "zh", // 中文（简繁都归到这里：只有简体一套译文）
            0x09 => "en",
            0x11 => "ja",
            0x12 => "ko",
            0x19 => "ru",
            0x0C => "fr",
            0x07 => "de",
            0x0A => "es",
            0x16 => "pt",
            0x10 => "it",
            0x29 => "fa", // 波斯语
            _ => "en",
        };
    }
    #[cfg(not(windows))]
    {
        let raw = std::env::var("LANG")
            .or_else(|_| std::env::var("LC_ALL"))
            .unwrap_or_default()
            .to_lowercase();
        for (code, _) in LANGS {
            if raw.starts_with(code) {
                return code;
            }
        }
        "en"
    }
}

/// 全部键（测试用：字体覆盖检查要把整张表过一遍）
#[cfg(test)]
pub fn all_keys() -> Vec<&'static str> {
    TABLE.iter().map(|(k, _)| *k).collect()
}

/// 波斯语译文（已做呈现形 + 视觉顺序），测试用。
///
/// 刻意不走 `set_current` 再去 `tr`：语言是全局状态，测试并行跑的时候
/// 会把别的用例切到波斯语。
#[cfg(test)]
pub fn farsi_texts() -> Vec<(&'static str, &'static str)> {
    TABLE.iter().map(|(k, v)| (*k, visual(v[FA - 1]))).collect()
}

/// 查一条译文（中文原文 → 当前语言）。查不到就用原文。
pub fn tr(zh: &'static str) -> &'static str {
    let i = current_index();
    if i == 0 {
        return zh;
    }
    let raw = TABLE
        .iter()
        .find(|(k, _)| *k == zh)
        .map(|(_, v)| v[i - 1])
        .unwrap_or(zh);
    if i == FA { visual(raw) } else { raw }
}

/// 动态文本（例如后端状态）查翻译；查不到时由调用方保留原文。
pub fn tr_dynamic(zh: &str) -> Option<&'static str> {
    let i = current_index();
    if i == 0 {
        return None;
    }
    let raw = TABLE
        .iter()
        .find(|(k, _)| *k == zh)
        .map(|(_, v)| v[i - 1])?;
    Some(if i == FA { visual(raw) } else { raw })
}

/// 给运行时字符串（例如保存内容下拉框）生成可拥有的界面文本。
/// 找不到翻译时保留原值；中文界面也直接返回原值。
pub fn tr_string(text: &str) -> String {
    tr_dynamic(text).unwrap_or(text).to_string()
}

/// 波斯语专用：把句子变成「画到屏幕上就是对的」那种字符串。
///
/// 两个渲染端都只会按从左到右、逐字符画字：
/// - egui 用 ab_glyph 取字形，不做 GSUB，阿拉伯字母不会连写；
/// - 设置菜单是 GDI 的 `TextOutW`，同样不做 RTL 排版。
/// 所以这里做两步：
/// 1. `arabic_reshape` 按上下文把字母换成 Unicode 呈现形（U+FE70–U+FEFF），
///    没有整形的引擎也能看出正确的字形；
/// 2. `unicode_bidi` 算出视觉顺序，右到左的段把字符反转，
///    拼成一条「从屏幕上左到右」的字符串。
/// 结果按原文缓存，同一个键只算一次，`tr()` 的签名不用动。
fn visual(s: &'static str) -> &'static str {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, &'static str>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock() {
        if let Some(v) = map.get(s) {
            return v;
        }
    }
    let shaped = arabic_reshaper::arabic_reshape(s);
    let leaked: &'static str = Box::leak(visual_order(&shaped).into_boxed_str());
    if let Ok(mut map) = cache.lock() {
        map.insert(s, leaked);
    }
    leaked
}

/// 按 bidi 重排成视觉顺序：LTR 段原样，RTL 段字符反转。
fn visual_order(s: &str) -> String {
    let info = unicode_bidi::BidiInfo::new(s, None);
    let mut out = String::with_capacity(s.len());
    for para in &info.paragraphs {
        // `levels` 是按字节的逻辑位置表，`runs` 是按视觉顺序排好的区间——
        // 两者不是一一对应，level 要按 run 的起始字节回查。
        let (levels, runs) = info.visual_runs(para, para.range.clone());
        for run in &runs {
            let level = levels[run.start];
            let part = &s[run.clone()];
            if level.is_rtl() {
                out.extend(part.chars().rev());
            } else {
                out.push_str(part);
            }
        }
    }
    out
}

/// 译文表：中文原文 + 10 种语言（顺序同 LANGS[1..]：en ja ko ru fr de es pt it fa）
const TABLE: &[(&str, [&str; 10])] = &[
    // ---- 设置菜单 ----
    ("设置", ["Settings", "設定", "설정", "Настройки", "Réglages", "Einstellungen", "Ajustes", "Configurações", "Impostazioni", "تنظیمات"]),
    ("窗口置顶", ["Always on top", "最前面に表示", "항상 위", "Поверх всех окон", "Toujours au-dessus", "Immer im Vordergrund", "Siempre visible", "Sempre no topo", "Sempre in primo piano", "همیشه در بالا"]),
    ("已置顶", ["On", "オン", "켜짐", "Вкл.", "Activé", "An", "Activado", "Ativado", "Attivo", "روشن"]),
    ("未置顶", ["Off", "オフ", "꺼짐", "Выкл.", "Désactivé", "Aus", "Desactivado", "Desativado", "Disattivo", "خاموش"]),
    ("字幕", ["Subtitles", "字幕", "자막", "Субтитры", "Sous-titres", "Untertitel", "Subtítulos", "Legendas", "Sottotitoli", "زیرنویس"]),
    ("无字幕", ["No subtitles", "字幕なし", "자막 없음", "Без субтитров", "Sans sous-titres", "Keine Untertitel", "Sin subtítulos", "Sem legendas", "Nessun sottotitolo", "بدون زیرنویس"]),
    ("画面文字", ["Screen text", "画面文字", "화면 글자", "Текст в кадре", "Texte à l'écran", "Bildtext", "Texto en pantalla", "Texto na tela", "Testo a schermo", "متن تصویر"]),
    ("置顶", ["On top", "最前面", "고정", "Сверху", "Épingler", "Anheften", "Fijar", "Fixar", "Fissa", "سنجاق"]),
    ("模型", ["Models", "モデル", "모델", "Модели", "Modèles", "Modelle", "Modelos", "Modelos", "Modelli", "مدل ها"]),
    ("任务中心", ["Tasks", "タスク", "작업 센터", "Задачи", "Tâches", "Aufgaben", "Tareas", "Tarefas", "Attività", "مرکز کارها"]),
    ("界面语言", ["Language", "表示言語", "언어", "Язык интерфейса", "Langue", "Sprache", "Idioma", "Idioma", "Lingua", "زبان رابط"]),
    ("帮助", ["Help", "ヘルプ", "도움말", "Справка", "Aide", "Hilfe", "Ayuda", "Ajuda", "Aiuto", "راهنما"]),
    ("关于", ["About", "このアプリについて", "정보", "О программе", "À propos", "Über", "Acerca de", "Sobre", "Informazioni", "درباره"]),
    ("网络中转", ["Network relay", "ネットワーク中継", "네트워크 중계", "Сетевой транзит", "Relais réseau", "Netzwerk-Relais", "Retransmisión de red", "Retransmissão de rede", "Relay di rete", "ترانزیت شبکه"]),
    ("中转中", ["Relaying", "中継中", "중계 중", "Транзит", "Relais actif", "Relais aktiv", "Retransmitiendo", "Retransmitindo", "In relay", "در حال ترانزیت"]),
    ("实验", ["Experimental", "実験的", "실험적", "Эксперимент", "Expérimental", "Experimentell", "Experimental", "Experimental", "Sperimentale", "آزمایشی"]),
    ("关", ["Off", "オフ", "꺼짐", "Выкл.", "Désactivé", "Aus", "Desactivado", "Desativado", "Disattivato", "خاموش"]),
    ("仅局域网", ["LAN only", "LAN のみ", "LAN 전용", "Только LAN", "LAN uniquement", "Nur LAN", "Solo LAN", "Apenas LAN", "Solo LAN", "فقط شبکه محلی"]),
    ("局域网", ["LAN", "LAN", "LAN", "LAN", "LAN", "LAN", "LAN", "LAN", "LAN", "LAN"]),
    ("节点", ["nodes", "ノード", "노드", "узлов", "nœuds", "Knoten", "nodos", "nós", "nodi", "گره"]),
    ("新建转录…", ["New transcription…", "新規文字起こし…", "새 전사…", "Новая расшифровка…", "Nouvelle transcription…", "Neue Transkription…", "Nueva transcripción…", "Nova transcrição…", "Nuova trascrizione…", "رونویسی جدید…"]),
    ("跟随系统", ["Follow system", "システムに従う", "시스템 설정", "Как в системе", "Suivre le système", "Systemeinstellung", "Seguir el sistema", "Seguir o sistema", "Segui il sistema", "پیروی از سیستم"]),
    ("关闭字幕编辑模式", ["Turn off subtitle editing", "字幕編集を終了", "자막 편집 끄기", "Выкл. правку субтитров", "Désactiver l'édition", "Untertitelbearbeitung aus", "Desactivar edición", "Desativar edição", "Disattiva modifica", "بستن ویرایش زیرنویس"]),
    ("列表编辑字幕", ["Edit subtitles in list", "リストで字幕編集", "목록에서 자막 편집", "Правка в списке", "Modifier en liste", "Liste bearbeiten", "Editar en lista", "Editar em lista", "Modifica in elenco", "ویرایش در فهرست"]),
    ("时间轴编辑字幕", ["Edit subtitles on timeline", "タイムラインで字幕編集", "타임라인에서 자막 편집", "Правка на таймлайне", "Modifier sur la timeline", "Auf Zeitleiste bearbeiten", "Editar en línea de tiempo", "Editar na linha do tempo", "Modifica sulla timeline", "ویرایش روی خط زمان"]),
    ("字幕样式", ["Subtitle style", "字幕スタイル", "자막 스타일", "Стиль субтитров", "Style des sous-titres", "Untertitelstil", "Estilo de subtítulos", "Estilo das legendas", "Stile sottotitoli", "سبک زیرنویس"]),
    ("当前", ["Active", "使用中", "사용 중", "Активно", "Actif", "Aktiv", "Activo", "Ativo", "Attivo", "فعال"]),
    ("字幕显示", ["Show subtitles", "字幕を表示", "자막 표시", "Показывать субтитры", "Afficher les sous-titres", "Untertitel anzeigen", "Mostrar subtítulos", "Mostrar legendas", "Mostra sottotitoli", "نمایش زیرنویس"]),
    ("显示", ["Display", "表示", "표시", "Показ", "Affichage", "Anzeige", "Mostrar", "Exibição", "Visualizza", "نمایش"]),
    ("双语", ["Bilingual", "二言語", "이중 언어", "Два языка", "Bilingue", "Zweisprachig", "Bilingüe", "Bilíngue", "Bilingue", "دوزبانه"]),
    ("原文", ["Original", "原文", "원문", "Оригинал", "Original", "Original", "Original", "Original", "Originale", "متن اصلی"]),
    ("译文", ["Translation", "訳文", "번역문", "Перевод", "Traduction", "Übersetzung", "Traducción", "Tradução", "Traduzione", "ترجمه"]),
    ("主行", ["Main line", "メイン行", "주 행", "Основная строка", "Ligne principale", "Hauptzeile", "Línea principal", "Linha principal", "Riga principale", "خط اصلی"]),
    ("副行", ["Sub line", "サブ行", "보조 행", "Доп. строка", "Ligne secondaire", "Nebenlinie", "Línea secundaria", "Linha secundária", "Riga secondaria", "خط دوم"]),
    ("描边", ["Outline", "縁取り", "외곽선", "Обводка", "Contour", "Kontur", "Contorno", "Contorno", "Bordo", "حاشیه"]),
    ("贴底", ["Bottom margin", "下余白", "하단 여백", "Отступ снизу", "Marge basse", "Unterer Rand", "Margen inferior", "Margem inferior", "Margine inferiore", "فاصله پایین"]),
    ("恢复默认", ["Reset", "既定に戻す", "기본값", "Сбросить", "Réinitialiser", "Zurücksetzen", "Restablecer", "Restaurar", "Ripristina", "بازنشانی"]),
    ("先打开一个视频，字幕样式才跟着变", ["Open a video first: style applies to the playing picture", "動画を開くと字幕スタイルが変わります", "동영상을 열면 자막 스타일이 적용됩니다", "Откройте видео: стиль применяется к картинке", "Ouvrez une vidéo : le style s'applique à l'image", "Erst Video öffnen: Der Stil wirkt aufs Bild", "Abre un video: el estilo se aplica a la imagen", "Abra um vídeo: o estilo vale para a imagem", "Apri un video: lo stile vale per l'immagine", "ابتدا ویدیو را باز کنید تا سبک زیرنویس اعمال شود"]),
    ("载入本地字幕…", ["Load local subtitles…", "ローカル字幕を読み込む…", "로컬 자막 불러오기…", "Загрузить локальные субтитры…", "Charger des sous-titres…", "Lokale Untertitel laden…", "Cargar subtítulos locales…", "Carregar legendas locais…", "Carica sottotitoli locali…", "بارگذاری زیرنویس محلی…"]),
    ("还没有字幕：可载入本地字幕，或新建转录", ["No subtitles yet: load a local file or start a transcription", "字幕がありません：ローカル字幕を読み込むか、文字起こしを開始", "자막이 없습니다: 로컬 자막을 불러오거나 전사를 시작하세요", "Субтитров нет: загрузите файл или запустите расшифровку", "Pas de sous-titres : chargez un fichier ou lancez une transcription", "Noch keine Untertitel: Datei laden oder Transkription starten", "Sin subtítulos: carga un archivo o inicia una transcripción", "Sem legendas: carregue um arquivo ou inicie uma transcrição", "Nessun sottotitolo: carica un file o avvia una trascrizione", "هنوز زیرنویسی نیست: زیرنویس محلی را بارگذاری کنید یا رونویسی جدید بسازید"]),
    // ---- 关于 ----
    ("关于 SubPlayer", ["About SubPlayer", "SubPlayer について", "SubPlayer 정보", "О SubPlayer", "À propos de SubPlayer", "Über SubPlayer", "Acerca de SubPlayer", "Sobre o SubPlayer", "Informazioni su SubPlayer", "درباره SubPlayer"]),
    ("版本", ["Version", "バージョン", "버전", "Версия", "Version", "Version", "Versión", "Versão", "Versione", "نسخه"]),
    ("作者", ["Author", "作者", "제작자", "Автор", "Auteur", "Autor", "Autor", "Autor", "Autore", "نویسنده"]),
    ("电子邮件", ["Email", "メール", "이메일", "Эл. почта", "E-mail", "E-Mail", "Correo", "E-mail", "Email", "ایمیل"]),
    ("QQ群", ["QQ group", "QQ グループ", "QQ 그룹", "Группа QQ", "Groupe QQ", "QQ-Gruppe", "Grupo QQ", "Grupo QQ", "Gruppo QQ", "گروه QQ"]),
    ("内核", ["Core", "コア", "코어", "Ядро", "Moteur", "Kern", "Motor", "Núcleo", "Motore", "هسته"]),
    ("界面", ["Interface", "インターフェース", "인터페이스", "Интерфейс", "Interface", "Oberfläche", "Interfaz", "Interface", "Interfaccia", "رابط"]),
    ("转录", ["Transcription", "文字起こし", "전사", "Расшифровка", "Transcription", "Transkription", "Transcripción", "Transcrição", "Trascrizione", "رونویسی"]),
    ("翻译", ["Translation", "翻訳", "번역", "Перевод", "Traduction", "Übersetzung", "Traducción", "Tradução", "Traduzione", "ترجمه"]),
    ("后端", ["Backend", "バックエンド", "백엔드", "Бэкенд", "Backend", "Backend", "Backend", "Backend", "Backend", "بک اند"]),
    ("代码库", ["Libraries", "ライブラリ", "라이브러리", "Библиотеки", "Bibliothèques", "Bibliotheken", "Bibliotecas", "Bibliotecas", "Librerie", "کتابخانه ها"]),
    ("在线播放器", ["Players online", "オンラインのプレイヤー", "온라인 플레이어", "Плееров онлайн", "Lecteurs en ligne", "Spieler online", "Reproductores en línea", "Players on-line", "Lettori online", "پخش کنندههای آنلاین"]),
    ("未接入网络", ["local only", "ローカルのみ", "로컬만", "только локально", "local seul", "nur lokal", "solo local", "só local", "solo locale", "فقط محلی"]),
    ("应用", ["App", "アプリ", "앱", "Приложение", "Application", "App", "App", "App", "App", "برنامه"]),
    ("技术栈", ["Tech stack", "技術スタック", "기술 스택", "Технологии", "Technologies", "Technologie", "Tecnologías", "Tecnologia", "Tecnologia", "پشته فناوری"]),
    ("服务", ["Services", "サービス", "서비스", "Сервисы", "Services", "Dienste", "Servicios", "Serviços", "Servizi", "سرویس‌ها"]),
    ("构建时间", ["Build time", "ビルド日時", "빌드 시간", "Время сборки", "Compilation", "Build-Zeit", "Compilación", "Compilação", "Compilazione", "زمان ساخت"]),
    ("本地字幕播放器 · 转录 · 翻译", ["Local subtitle player · transcription · translation", "ローカル字幕プレーヤー・文字起こし・翻訳", "로컬 자막 플레이어 · 전사 · 번역", "Локальный плеер субтитров · расшифровка · перевод", "Lecteur de sous-titres local · transcription · traduction", "Lokaler Untertitelplayer · Transkription · Übersetzung", "Reproductor de subtítulos local · transcripción · traducción", "Player de legendas local · transcrição · tradução", "Lettore di sottotitoli locale · trascrizione · traduzione", "پخش‌کننده زیرنویس محلی · رونویسی · ترجمه"]),
    ("打开帮助文档", ["Open help", "ヘルプを開く", "도움말 열기", "Открыть справку", "Ouvrir l'aide", "Hilfe öffnen", "Abrir ayuda", "Abrir ajuda", "Apri guida", "باز کردن راهنما"]),
    ("已复制", ["Copied", "コピーしました", "복사됨", "Скопировано", "Copié", "Kopiert", "Copiado", "Copiado", "Copiato", "کپی شد"]),
    // ---- 顶栏与字幕表的动态串（这些以前是写死的，切英文会漏 ----
    ("句", ["lines", "文", "줄", "строк", "lignes", "Zeilen", "líneas", "linhas", "righe", "خط"]),
    ("时间", ["Time", "時間", "시간", "Время", "Temps", "Zeit", "Tiempo", "Tempo", "Tempo", "زمان"]),
    ("已完成", ["Done", "完了", "완료", "Готово", "Terminé", "Fertig", "Listo", "Concluído", "Fatto", "انجام شد"]),
    ("已翻译", ["Translated", "翻訳済み", "번역됨", "Переведено", "Traduit", "Übersetzt", "Traducido", "Traduzido", "Tradotto", "ترجمه شد"]),
    ("转录中", ["Transcribing", "文字起こし中", "전사 중", "Распознавание", "Transcription", "Transkription", "Transcribiendo", "Transcrevendo", "Trascrizione", "در حال رونویسی"]),
    ("待翻译", ["To translate", "翻訳待ち", "번역 대기", "К переводу", "À traduire", "Zu übersetzen", "Por traducir", "A traduzir", "Da tradurre", "در انتظار ترجمه"]),
    ("翻译中", ["Translating", "翻訳中", "번역 중", "Перевод", "Traduction", "Übersetzung", "Traduciendo", "Traduzindo", "Traduzione", "در حال ترجمه"]),
    ("已取消", ["Cancelled", "キャンセル済み", "취소됨", "Отменено", "Annulé", "Abgebrochen", "Cancelado", "Cancelado", "Annullato", "لغو شد"]),
    ("已中断", ["Interrupted", "中断", "중단됨", "Прервано", "Interrompu", "Unterbrochen", "Interrumpido", "Interrompido", "Interrotto", "قطع شد"]),
    ("翻译成", ["Translate to", "翻訳先", "번역 대상", "Перевести на", "Traduire vers", "Übersetzen nach", "Traducir a", "Traduzir para", "Traduci in", "ترجمه به"]),
    ("术语表", ["Glossary", "用語集", "용어집", "Глоссарий", "Glossaire", "Glossar", "Glosario", "Glossário", "Glossario", "واژه نامه"]),
    ("在下方插入行", ["Insert row below", "下に行を挿入", "아래에 행 삽입", "Вставить строку ниже", "Insérer une ligne dessous", "Zeile darunter einfügen", "Insertar fila debajo", "Inserir linha abaixo", "Inserisci riga sotto", "درج سطر در پایین"]),
    ("删除这一句", ["Delete line", "この行を削除", "이 줄 삭제", "Удалить строку", "Supprimer la ligne", "Zeile löschen", "Eliminar línea", "Excluir linha", "Elimina riga", "حذف این خط"]),
    ("重新翻译这一句", ["Retranslate line", "この行を再翻訳", "이 줄 다시 번역", "Перевести заново", "Retraduire la ligne", "Zeile neu übersetzen", "Retraducir línea", "Retraduzir linha", "Ritraduci riga", "ترجمه دوباره این خط"]),
    ("表正在跑任务，现在不能增删", [
        "This table is read-only while the job is running",
        "処理中はこの表を編集できません",
        "작업 중에는 이 표를 편집할 수 없습니다",
        "Пока идёт задача, таблицу менять нельзя",
        "Table en lecture seule pendant le traitement",
        "Während der Auftrag läuft, ist die Tabelle schreibgeschützt",
        "Tabla de solo lectura mientras el trabajo está en curso",
        "Tabela somente leitura enquanto a tarefa roda",
        "Tabella in sola lettura durante il lavoro",
        "در حین اجرای کار، جدول قابل ویرایش نیست",
    ]),
    ("重新载入", ["Reload", "再読み込み", "다시 불러오기", "Перечитать", "Recharger", "Neu laden", "Recargar", "Recarregar", "Ricarica", "بارگذاری دوباره"]),
    ("本片", ["This video", "この作品", "이 작품", "Это видео", "Ce fichier", "Dieses Video", "Este vídeo", "Este vídeo", "Questo video", "این ویدیو"]),
    ("全局", ["Global", "全体", "전체", "Общая", "Globale", "Global", "Global", "Global", "Globale", "سراسری"]),
    ("加一行", ["Add row", "行を追加", "행 추가", "Добавить строку", "Ajouter une ligne", "Zeile hinzufügen", "Añadir fila", "Adicionar linha", "Aggiungi riga", "افزودن سطر"]),
    ("原词 + Tab + 译法，一行一条；# 开头是注释，改完自动保存", [
        "Source + Tab + target, one per line; # starts a comment, saved as you type",
        "原語 + Tab + 訳語、1 行 1 件；# から始まる行はコメント、入力と同時に保存",
        "원어 + Tab + 번역어, 한 줄에 하나; # 로 시작하면 주석, 입력하면 자동 저장",
        "Оригинал + Tab + перевод, по одному в строке; # — комментарий, сохраняется на лету",
        "Source + Tab + cible, une par ligne ; # débute un commentaire, enregistré à la frappe",
        "Original + Tab + Übersetzung, eine pro Zeile; # beginnt einen Kommentar, wird beim Tippen gespeichert",
        "Original + Tab + traducción, una por línea; # inicia un comentario, se guarda al escribir",
        "Original + Tab + tradução, uma por linha; # inicia um comentário, salvo ao digitar",
        "Originale + Tab + traduzione, una per riga; # avvia un commento, salvato mentre digiti",
        "متن اصلی + Tab + ترجمه، هر خط یکی؛ # شروع توضیح است، هنگام تایپ ذخیره می شود",
    ]),
    ("重置偏移", ["Reset offset", "オフセットを戻す", "오프셋 초기화", "Сбросить смещение", "Réinitialiser le décalage", "Versatz zurücksetzen", "Restablecer desfase", "Redefinir deslocamento", "Reimposta offset", "بازنشانی جابهجایی"]),
    ("跟随播放", ["Follow playback", "再生に追従", "재생 따라가기", "Следовать за плейбеком", "Suivre la lecture", "Wiedergabe folgen", "Seguir reproducción", "Acompanhar reprodução", "Segui riproduzione", "همگام با پخش"]),
    ("取消任务", ["Cancel", "キャンセル", "취소", "Отменить", "Annuler", "Abbrechen", "Cancelar", "Cancelar", "Annulla", "لغو"]),
    ("继续转录", ["Resume", "再開", "이어서 전사", "Продолжить", "Reprendre", "Fortsetzen", "Reanudar", "Retomar", "Riprendi", "ادامه"]),
    ("中文", ["Chinese", "中国語", "중국어", "Китайский", "Chinois", "Chinesisch", "Chino", "Chinês", "Cinese", "چینی"]),
    ("繁體中文", ["Traditional Chinese", "繁体字中国語", "번체 중국어", "Традиционный китайский", "Chinois traditionnel", "Traditionelles Chinesisch", "Chino tradicional", "Chinês tradicional", "Cinese tradizionale", "چینی سنتی"]),
    ("粵語", ["Cantonese", "広東語", "광둥어", "Кантонский", "Cantonais", "Kantonesisch", "Cantonés", "Cantonês", "Cantonese", "کانتونی"]),
    ("返回", ["Back", "戻る", "뒤로", "Назад", "Retour", "Zurück", "Volver", "Voltar", "Indietro", "بازگشت"]),
    ("等待中", ["Pending", "待機中", "대기 중", "Ожидание", "En attente", "Wartend", "En espera", "Aguardando", "In attesa", "در انتظار"]),
    ("失败", ["Failed", "失敗", "실패", "Ошибка", "Échec", "Fehlgeschlagen", "Fallido", "Falhou", "Non riuscito", "ناموفق"]),
    ("未知", ["Unknown", "不明", "알 수 없음", "Неизвестно", "Inconnu", "Unbekannt", "Desconocido", "Desconhecido", "Sconosciuto", "نامشخص"]),
    ("全部", ["All", "すべて", "전체", "Все", "Tout", "Alle", "Todo", "Tudo", "Tutti", "همه"]),
    ("进行中", ["Active", "進行中", "진행 중", "Активные", "En cours", "Aktiv", "En curso", "Em andamento", "In corso", "در حال انجام"]),
    ("需处理", ["Needs attention", "要対応", "처리 필요", "Требуют внимания", "À traiter", "Zu prüfen", "Requieren atención", "Precisam atenção", "Da gestire", "نیازمند رسیدگی"]),
    ("搜索文件名、ID、阶段或错误", ["Search filename, ID, stage or error", "ファイル名・ID・状態・エラーを検索", "파일명, ID, 단계 또는 오류 검색", "Поиск по имени, ID, этапу или ошибке", "Rechercher nom, ID, étape ou erreur", "Dateiname, ID, Phase oder Fehler suchen", "Buscar nombre, ID, fase o error", "Pesquisar nome, ID, etapa ou erro", "Cerca nome, ID, fase o errore", "جستجوی نام، شناسه، مرحله یا خطا"]),
    ("清空搜索", ["Clear search", "検索をクリア", "검색 지우기", "Очистить поиск", "Effacer la recherche", "Suche löschen", "Borrar búsqueda", "Limpar pesquisa", "Cancella ricerca", "پاک کردن جستجو"]),
    ("正在读取历史任务…", ["Loading task history…", "履歴を読み込み中…", "작업 기록 불러오는 중…", "Загрузка истории…", "Chargement de l’historique…", "Verlauf wird geladen…", "Cargando historial…", "Carregando histórico…", "Caricamento cronologia…", "در حال خواندن تاریخچه…"]),
    ("没有符合搜索和筛选条件的任务。", ["No tasks match the search and filter.", "検索と絞り込みに一致するタスクはありません。", "검색 및 필터와 일치하는 작업이 없습니다.", "Нет задач по заданным условиям.", "Aucune tâche ne correspond à la recherche.", "Keine Aufgaben für Suche und Filter.", "No hay tareas que coincidan con la búsqueda.", "Nenhuma tarefa corresponde à pesquisa.", "Nessuna attività corrisponde a ricerca e filtro.", "کاری با جستجو و فیلتر مطابقت ندارد."]),
    ("移除", ["Remove", "削除", "제거", "Убрать", "Retirer", "Entfernen", "Quitar", "Remover", "Rimuovi", "حذف"]),
    // ---- 顶栏 / 控制栏 ----
    ("刷新", ["Refresh", "更新", "새로고침", "Обновить", "Actualiser", "Aktualisieren", "Actualizar", "Atualizar", "Aggiorna", "به روزرسانی"]),
    ("收起", ["Collapse", "閉じる", "접기", "Свернуть", "Réduire", "Einklappen", "Contraer", "Recolher", "Comprimi", "جمع کردن"]),
    ("撤销", ["Undo", "元に戻す", "실행 취소", "Отменить", "Annuler", "Rückgängig", "Deshacer", "Desfazer", "Annulla", "واگرد"]),
    ("新建", ["New", "新規", "새로", "Новая", "Nouveau", "Neu", "Nueva", "Nova", "Nuova", "جدید"]),
    ("播放", ["Play", "再生", "재생", "Играть", "Lecture", "Wiedergabe", "Reproducir", "Reproduzir", "Riproduci", "پخش"]),
    ("暂停", ["Pause", "一時停止", "일시정지", "Пауза", "Pause", "Pause", "Pausa", "Pausa", "Pausa", "توقف"]),
    ("静音", ["Mute", "ミュート", "음소거", "Без звука", "Muet", "Stumm", "Silencio", "Mudo", "Muto", "بی صدا"]),
    ("倍速", ["Speed", "速度", "속도", "Скорость", "Vitesse", "Geschwindigkeit", "Velocidad", "Velocidade", "Velocità", "سرعت"]),
    ("全屏", ["Fullscreen", "全画面", "전체 화면", "Полный экран", "Plein écran", "Vollbild", "Pantalla completa", "Tela cheia", "Schermo intero", "تمام صفحه"]),
    // ---- 字幕表 ----
    ("字幕表", ["Subtitle list", "字幕リスト", "자막 목록", "Список субтитров", "Liste des sous-titres", "Untertitelliste", "Lista de subtítulos", "Lista de legendas", "Elenco sottotitoli", "فهرست زیرنویس"]),
    ("查找", ["Search", "検索", "검색", "Поиск", "Rechercher", "Suchen", "Buscar", "Pesquisar", "Cerca", "جستجو"]),
    ("另存为", ["Save as", "名前を付けて保存", "다른 이름으로 저장", "Сохранить как", "Enregistrer sous", "Speichern unter", "Guardar como", "Salvar como", "Salva con nome", "ذخیره به عنوان"]),
    ("载入字幕", ["Load subtitles", "字幕を読み込む", "자막 불러오기", "Загрузить субтитры", "Charger les sous-titres", "Untertitel laden", "Cargar subtítulos", "Carregar legendas", "Carica sottotitoli", "بارگذاری زیرنویس"]),
    ("翻译成中文", ["Translate to Chinese", "中国語に翻訳", "중국어로 번역", "Перевести на китайский", "Traduire en chinois", "Ins Chinesische übersetzen", "Traducir al chino", "Traduzir para chinês", "Traduci in cinese", "ترجمه به چینی"]),
    ("本地字幕", ["Local subtitles", "ローカル字幕", "로컬 자막", "Локальные субтитры", "Sous-titres locaux", "Lokale Untertitel", "Subtítulos locales", "Legendas locais", "Sottotitoli locali", "زیرنویس محلی"]),
    ("样式", ["Style", "スタイル", "스타일", "Стиль", "Style", "Stil", "Estilo", "Estilo", "Stile", "سبک"]),
    ("＋ 新建", ["＋ New", "＋ 新規", "＋ 새로", "＋ Новая", "＋ Nouveau", "＋ Neu", "＋ Nueva", "＋ Nova", "＋ Nuova", "＋ جدید"]),
    ("已打开帮助文档", ["Help opened", "ヘルプを開きました", "도움말을 열었습니다", "Справка открыта", "Aide ouverte", "Hilfe geöffnet", "Ayuda abierta", "Ajuda aberta", "Aiuto aperto", "راهنما باز شد"]),
    ("把视频拖进来开始播放", ["Drop a video here to start", "動画をドロップして再生", "동영상을 끌어다 놓으면 재생됩니다", "Перетащите видео сюда", "Glissez une vidéo ici", "Video hierher ziehen", "Arrastra un video aquí", "Arraste um vídeo aqui", "Trascina qui un video", "برای شروع ویدیو را اینجا رها کنید"]),
    ("本地文件", ["Local file", "ローカルファイル", "로컬 파일", "Локальный файл", "Fichier local", "Lokale Datei", "Archivo local", "Arquivo local", "File locale", "فایل محلی"]),
    ("保存中…", ["Saving…", "保存中…", "저장 중…", "Сохранение…", "Enregistrement…", "Speichern…", "Guardando…", "Salvando…", "Salvataggio…", "در حال ذخیره…"]),
    ("未保存", ["Unsaved", "未保存", "저장 안 됨", "Не сохранено", "Non enregistré", "Nicht gespeichert", "Sin guardar", "Não salvo", "Non salvato", "ذخیره نشده"]),
    ("已保存", ["Saved", "保存済み", "저장됨", "Сохранено", "Enregistré", "Gespeichert", "Guardado", "Salvo", "Salvato", "ذخیره شد"]),
    ("重试保存", ["Retry save", "再保存", "다시 저장", "Повторить", "Réessayer", "Erneut speichern", "Reintentar", "Tentar de novo", "Riprova", "دوباره ذخیره"]),
    ("转录进行中 · 暂时只读", ["Transcribing · read-only", "文字起こし中・読み取り専用", "전사 중 · 읽기 전용", "Распознавание · только чтение", "Transcription · lecture seule", "Transkription · schreibgeschützt", "Transcribiendo · solo lectura", "Transcrevendo · somente leitura", "Trascrizione · sola lettura", "در حال رونویسی · فقط خواندنی"]),
    ("收起字幕表 (T)", ["Collapse subtitle list (T)", "字幕リストを閉じる (T)", "자막 목록 접기 (T)", "Свернуть список (T)", "Réduire la liste (T)", "Untertitelliste einklappen (T)", "Contraer lista (T)", "Recolher lista (T)", "Comprimi elenco (T)", "جمع کردن فهرست (T)"]),
    ("Ctrl+O 打开文件 · 拖进来也行", ["Ctrl+O to open a file · or drop it in", "Ctrl+O で開く・ドラッグでも可", "Ctrl+O 파일 열기 · 끌어다 놓아도 됨", "Ctrl+O — открыть файл · или перетащите", "Ctrl+O pour ouvrir · ou glissez un fichier", "Strg+O öffnet · oder hineinziehen", "Ctrl+O para abrir · o arrastra el archivo", "Ctrl+O para abrir · ou arraste o arquivo", "Ctrl+O per aprire · o trascina il file", "Ctrl+O برای باز کردن · یا فایل را رها کنید"]),
    ("或点右上角「设置 → 新建转录…」交给本机管线", ["or use Settings → New transcription…", "または右上の「設定 → 新規文字起こし…」", "또는 오른쪽 위 설정 → 새 전사…", "или «Настройки → Новая расшифровка…»", "ou Réglages → Nouvelle transcription…", "oder Einstellungen → Neue Transkription…", "o Ajustes → Nueva transcripción…", "ou Configurações → Nova transcrição…", "oppure Impostazioni → Nuova trascrizione…", "یا از تنظیمات → رونویسی جدید استفاده کنید"]),
    // ---- 播放列表 / 直播 / 窗口 ----
    ("直播", ["Live", "ライブ", "라이브", "Эфир", "Direct", "Live", "Directo", "Ao vivo", "Diretta", "زنده"]),
    ("音频", ["Audio", "音声", "오디오", "Аудио", "Audio", "Audio", "Audio", "Áudio", "Audio", "صدا"]),
    ("添加", ["Add", "追加", "추가", "Добавить", "Ajouter", "Hinzufügen", "Añadir", "Adicionar", "Aggiungi", "افزودن"]),
    ("上移", ["Move up", "上へ", "위로", "Вверх", "Monter", "Nach oben", "Subir", "Subir", "Sposta su", "بالا"]),
    ("下移", ["Move down", "下へ", "아래로", "Вниз", "Descendre", "Nach unten", "Bajar", "Descer", "Sposta giù", "پایین"]),
    ("打开", ["Open", "開く", "열기", "Открыть", "Ouvrir", "Öffnen", "Abrir", "Abrir", "Apri", "باز کردن"]),
    ("已打开", ["Open", "開いています", "열림", "Открыто", "Ouvert", "Geöffnet", "Abierto", "Aberto", "Aperto", "باز است"]),
    ("关闭当前任务，返回本地播放", ["Close task, return to local playback", "タスクを閉じてローカル再生へ", "작업 닫고 로컬 재생으로", "Закрыть задачу и вернуться к видео", "Fermer la tâche et revenir au lecteur", "Aufgabe schließen, zurück zur Wiedergabe", "Cerrar tarea y volver al reproductor", "Fechar tarefa e voltar ao player", "Chiudi attività e torna al player", "بستن کار و بازگشت به پخش محلی"]),
    ("未打开文件", ["No file open", "ファイルが開かれていません", "열린 파일 없음", "Файл не открыт", "Aucun fichier ouvert", "Keine Datei geöffnet", "Ningún archivo abierto", "Nenhum arquivo aberto", "Nessun file aperto", "فایلی باز نشده"]),
    ("直播中", ["Live", "ライブ配信中", "생방송 중", "В эфире", "En direct", "Live", "En directo", "Ao vivo", "In diretta", "در حال پخش زنده"]),
    ("停止直播", ["Stop live", "ライブを停止", "라이브 중지", "Остановить эфир", "Arrêter le direct", "Live beenden", "Detener directo", "Parar live", "Ferma diretta", "توقف پخش زنده"]),
    ("音量", ["Volume", "音量", "음량", "Громкость", "Volume", "Lautstärke", "Volumen", "Volume", "Volume", "صدا"]),
    ("关闭", ["Close", "閉じる", "닫기", "Закрыть", "Fermer", "Schließen", "Cerrar", "Fechar", "Chiudi", "بستن"]),
    ("最小化", ["Minimize", "最小化", "최소화", "Свернуть", "Réduire", "Minimieren", "Minimizar", "Minimizar", "Riduci a icona", "کوچک کردن"]),
    ("最大化", ["Maximize", "最大化", "최대화", "Развернуть", "Agrandir", "Maximieren", "Maximizar", "Maximizar", "Massimizza", "بزرگ کردن"]),
    ("还原", ["Restore", "元に戻す", "복원", "Восстановить", "Restaurer", "Wiederherstellen", "Restaurar", "Restaurar", "Ripristina", "بازیابی"]),
    // ---- 新建转录 ----
    ("新建转录", ["New transcription", "新規文字起こし", "새 전사", "Новая расшифровка", "Nouvelle transcription", "Neue Transkription", "Nueva transcripción", "Nova transcrição", "Nuova trascrizione", "رونویسی جدید"]),
    ("转录的就是播放器里当前这个文件。换片子请先在播放器里打开（拖进来也行）。", ["Transcribes the file currently in the player. To change files, open another one in the player first (or drag it in).", "プレイヤーで現在再生中のファイルを文字起こしします。別の動画に変えるには、先にプレイヤーで開くか、ドロップしてください。", "플레이어에 현재 있는 파일을 전사합니다. 다른 영상으로 바꾸려면 먼저 플레이어에서 열거나 끌어다 놓으세요.", "Расшифровывается текущий файл плеера. Чтобы сменить видео, сначала откройте его в плеере (можно перетащить).", "Transcrit le fichier actuel du lecteur. Pour changer de vidéo, ouvrez-la d’abord dans le lecteur (ou glissez-la).", "Transkribiert die aktuelle Datei im Player. Zum Wechseln zuerst eine andere Datei im Player öffnen (oder hineinziehen).", "Transcribe el archivo actual del reproductor. Para cambiar de video, abre otro primero en el reproductor (o arrástralo).", "Transcreve o arquivo atual do player. Para trocar de vídeo, abra outro primeiro no player (ou arraste).", "Trascrive il file attuale nel player. Per cambiare video, aprine prima un altro nel player (o trascinalo).", "رونویسی همان فایل فعلی پخشکننده. برای تغییر ویدیو، ابتدا آن را در پخشکننده باز کنید (یا بکشید و رها کنید)."]),
    ("现在没有在播放的本地文件。把一个音视频拖进播放器，再回来新建。", ["No local file is playing. Drag an audio or video file into the player, then come back to create one.", "再生中のローカルファイルがありません。音声または動画をプレイヤーにドロップしてから、もう一度作成してください。", "재생 중인 로컬 파일이 없습니다. 오디오나 동영상을 플레이어에 끌어다 놓고 다시 만들어 주세요.", "Сейчас не воспроизводится локальный файл. Перетащите аудио или видео в плеер и вернитесь к созданию.", "Aucun fichier local en lecture. Glissez un fichier audio ou vidéo dans le lecteur, puis revenez créer la tâche.", "Aktuell wird keine lokale Datei wiedergegeben. Audio oder Video in den Player ziehen und erneut erstellen.", "No hay ningún archivo local reproduciéndose. Arrastra un audio o video al reproductor y vuelve a crearla.", "Nenhum arquivo local está reproduzindo. Arraste um áudio ou vídeo para o player e volte para criar.", "Nessun file locale in riproduzione. Trascina un audio o video nel player e torna per crearla.", "هیچ فایل محلی در حال پخش نیست. یک فایل صوتی یا ویدیویی به پخشکننده بکشید و برای ایجاد بازگردید."]),
    ("当前播放", ["Now playing", "再生中", "현재 재생", "Сейчас играет", "En lecture", "Aktuelle Wiedergabe", "Reproduciendo", "Reproduzindo", "In riproduzione", "در حال پخش"]),
    ("源语言", ["Source language", "原言語", "원본 언어", "Язык источника", "Langue source", "Ausgangssprache", "Idioma de origen", "Idioma de origem", "Lingua di origine", "زبان مبدأ"]),
    ("识别引擎", ["Recognition engine", "認識エンジン", "인식 엔진", "Движок распознавания", "Moteur de reconnaissance", "Erkennungs-Engine", "Motor de reconocimiento", "Mecanismo de reconhecimento", "Motore di riconoscimento", "موتور تشخیص"]),
    ("保存内容", ["Save content", "保存内容", "저장 내용", "Что сохранять", "Contenu à enregistrer", "Speicherinhalt", "Qué guardar", "Conteúdo a salvar", "Cosa salvare", "محتوای ذخیره"]),
    ("保存格式", ["Save format", "保存形式", "저장 형식", "Формат сохранения", "Format d’enregistrement", "Speicherformat", "Formato de guardado", "Formato de salvamento", "Formato di salvataggio", "قالب ذخیره"]),
    ("自动保存", ["Auto-save", "自動保存", "자동 저장", "Автосохранение", "Enregistrement auto", "Automatisch speichern", "Guardado automático", "Salvamento automático", "Salvataggio automatico", "ذخیره خودکار"]),
    ("拖入文件", ["On file drop", "ドロップしたファイル", "끌어온 파일", "Перетащенные файлы", "Fichiers déposés", "Abgelegte Dateien", "Archivos arrastrados", "Arquivos arrastados", "File trascinati", "فایل‌های رها شده"]),
    ("自动检测", ["Auto-detect", "自動検出", "자동 감지", "Автоопределение", "Détection auto", "Automatisch erkennen", "Detección automática", "Detecção automática", "Rilevamento automatico", "تشخیص خودکار"]),
    ("转录完成后保存到视频同目录", ["Save to the video’s folder after transcription", "完了後に動画と同じフォルダへ保存", "완료 후 동영상과 같은 폴더에 저장", "После расшифровки — в папку видео", "Enregistrer dans le dossier de la vidéo après transcription", "Nach der Transkription im Videoordner speichern", "Guardar en la carpeta del video al terminar", "Salvar na pasta do vídeo após a transcrição", "Salva nella cartella del video al termine", "ذخیره در پوشه ویدیو پس از رونویسی"]),
    ("拖入时创建转录任务（默认直接播放）", ["Create transcription task on drop (play directly by default)", "ドロップ時に文字起こしタスクを作成（既定は直接再生）", "놓을 때 전사 작업 생성(기본은 바로 재생)", "Создавать задачу при перетаскивании (по умолчанию просто играть)", "Créer une transcription au dépôt (lecture directe par défaut)", "Beim Ablegen Transkription erstellen (standardmäßig abspielen)", "Crear tarea al arrastrar (por defecto, reproducir)", "Criar tarefa ao arrastar (padrão: reproduzir)", "Crea trascrizione al rilascio (di default riproduci)", "ایجاد کار رونویسی هنگام رها کردن (پیش‌فرض پخش مستقیم)"]),
    ("正在创建…", ["Creating…", "作成中…", "생성 중…", "Создание…", "Création…", "Wird erstellt…", "Creando…", "Criando…", "Creazione…", "در حال ایجاد…"]),
    ("开始转录", ["Start transcription", "文字起こし開始", "전사 시작", "Начать расшифровку", "Lancer la transcription", "Transkription starten", "Iniciar transcripción", "Iniciar transcrição", "Avvia trascrizione", "شروع رونویسی"]),
    ("正在依次创建任务，请勿重复提交。", ["Creating tasks one by one; please do not submit again.", "順番に作成中です。再送信しないでください。", "작업을 순서대로 생성 중입니다. 다시 제출하지 마세요.", "Задачи создаются по очереди; не отправляйте повторно.", "Création séquentielle en cours, ne renvoyez pas.", "Aufgaben werden nacheinander erstellt; nicht erneut senden.", "Creando tareas en secuencia; no reenvíes.", "Criando tarefas em sequência; não envie novamente.", "Creazione attività in sequenza; non inviare di nuovo.", "در حال ایجاد ترتیبی کارها؛ دوباره ارسال نکنید."]),
    ("提示：后端显示识别模型尚未就绪；任务仍可创建，实际开始时可能需要加载模型。", ["Note: the backend says the recognition model is not ready yet. Tasks can still be created, but may need to load the model when they start.", "ヒント：バックエンドの認識モデルはまだ準備できていません。タスクは作成できますが、開始時にモデルの読み込みが必要になる場合があります。", "참고: 백엔드 인식 모델이 아직 준비되지 않았습니다. 작업은 만들 수 있지만 시작 시 모델 로딩이 필요할 수 있습니다.", "Подсказка: модель распознавания на бэкенде ещё не готова; задачу можно создать, но при запуске может потребоваться загрузка модели.", "Info : le modèle de reconnaissance du backend n’est pas prêt ; les tâches peuvent être créées, mais leur démarrage peut nécessiter le chargement du modèle.", "Hinweis: Das Erkennungsmodell im Backend ist noch nicht bereit. Aufgaben können erstellt werden, müssen beim Start aber eventuell das Modell laden.", "Aviso: el modelo de reconocimiento del backend aún no está listo; se pueden crear tareas, pero al iniciar quizá haya que cargar el modelo.", "Aviso: o modelo de reconhecimento do backend ainda não está pronto; tarefas podem ser criadas, mas talvez precisem carregar o modelo ao iniciar.", "Suggerimento: il modello di riconoscimento del backend non è ancora pronto; le attività si possono creare, ma all’avvio potrebbe essere necessario caricarlo.", "نکته: مدل تشخیص بک‌اند هنوز آماده نیست؛ کارها قابل ایجادند ولی هنگام شروع ممکن است نیاز به بارگذاری مدل باشد."]),
    // ---- 查找与替换 ----
    ("查找（输入即定位）", ["Find (type to jump)", "検索（入力すると移動）", "찾기(입력하면 바로 이동)", "Поиск (ввод сразу находит)", "Rechercher (saisir pour localiser)", "Suchen (Eingabe springt zum Treffer)", "Buscar (escribe para localizar)", "Pesquisar (digite para localizar)", "Cerca (digita per trovare)", "جستجو (تایپ برای مکان‌یابی)"]),
    ("区分大小写", ["Match case", "大文字小文字を区別", "대소문자 구분", "Учитывать регистр", "Sensible à la casse", "Groß-/Kleinschreibung beachten", "Distinguir mayúsculas", "Diferenciar maiúsculas", "Maiuscole/minuscole", "تطبیق حروف بزرگ و کوچک"]),
    ("只看匹配", ["Matches only", "一致のみ", "일치 항목만", "Только совпадения", "Correspondances seules", "Nur Treffer", "Solo coincidencias", "Só correspondências", "Solo corrispondenze", "فقط موارد مطابق"]),
    ("替换为（留空即删除）", ["Replace with (leave blank to delete)", "置換後（空欄で削除）", "바꿀 내용(비우면 삭제)", "Заменить на (пусто = удалить)", "Remplacer par (vide = supprimer)", "Ersetzen durch (leer = löschen)", "Reemplazar con (vacío = eliminar)", "Substituir por (vazio = excluir)", "Sostituisci con (vuoto = elimina)", "جایگزین با (خالی = حذف)"]),
    ("替换本条", ["Replace this", "この行を置換", "이 항목 바꾸기", "Заменить эту", "Remplacer celle-ci", "Diese ersetzen", "Reemplazar esta", "Substituir esta", "Sostituisci questa", "جایگزینی این مورد"]),
    ("全部替换", ["Replace all", "すべて置換", "모두 바꾸기", "Заменить все", "Tout remplacer", "Alle ersetzen", "Reemplazar todo", "Substituir tudo", "Sostituisci tutto", "جایگزینی همه"]),
    ("任务执行中，只能看不能改", ["Task running; view only", "タスク実行中は閲覧のみ", "작업 실행 중, 보기만 가능", "Задача выполняется: только просмотр", "Tâche en cours : lecture seule", "Aufgabe läuft: nur Anzeige", "Tarea en curso: solo lectura", "Tarefa em execução: somente leitura", "Attività in corso: sola lettura", "کار در حال اجرا، فقط مشاهده"]),
    ("上一处（Shift+Enter）", ["Previous (Shift+Enter)", "前へ（Shift+Enter）", "이전(Shift+Enter)", "Назад (Shift+Enter)", "Précédent (Shift+Enter)", "Zurück (Shift+Enter)", "Anterior (Shift+Enter)", "Anterior (Shift+Enter)", "Precedente (Shift+Enter)", "قبلی (Shift+Enter)"]),
    ("下一处（Enter）", ["Next (Enter)", "次へ（Enter）", "다음(Enter)", "Вперёд (Enter)", "Suivant (Enter)", "Weiter (Enter)", "Siguiente (Enter)", "Próximo (Enter)", "Successivo (Enter)", "بعدی (Enter)"]),
    ("只看匹配时，正在编辑的行不会消失", ["When filtering matches, the edited row stays visible", "一致のみでも編集中の行は表示されます", "일치 항목만 보기에서도 편집 중인 줄은 유지", "При фильтре совпадений редактируемая строка остаётся", "Avec les correspondances seules, la ligne éditée reste visible", "Bei „Nur Treffer“ bleibt die bearbeitete Zeile sichtbar", "Al filtrar, la fila en edición no desaparece", "Ao filtrar, a linha em edição não desaparece", "Filtrando, la riga in modifica non scompare", "هنگام نمایش مطابق‌ها، خط در حال ویرایش پنهان نمی‌شود"]),
    ("表格只剩命中行；正在编辑的那行不会消失", ["Table shows only matches; the edited row stays visible", "表は一致行のみ。編集中の行は残ります", "표는 일치하는 줄만 표시; 편집 중인 줄은 유지", "В таблице только совпадения; редактируемая строка остаётся", "Le tableau n’affiche que les correspondances ; la ligne éditée reste", "Tabelle zeigt nur Treffer; die bearbeitete Zeile bleibt", "La tabla muestra coincidencias; la fila en edición no desaparece", "A tabela mostra só correspondências; a linha em edição permanece", "Tabella: solo corrispondenze; la riga in modifica resta", "جدول فقط موارد مطابق را نشان می‌دهد؛ خط در حال ویرایش باقی می‌ماند"]),
    // ---- 空队列提示 ----
    ("队列里还没有视频文件", ["No videos in queue", "キューに動画がありません", "대기열에 동영상이 없습니다", "В очереди нет видео", "Aucune vidéo dans la file", "Keine Videos in der Warteschlange", "No hay videos en la cola", "Nenhum vídeo na fila", "Nessun video in coda", "ویدیویی در صف نیست"]),
    ("点「添加」选择 mp4 / mkv 等", ["Click Add to choose mp4 / mkv etc.", "「追加」をクリックして mp4 / mkv などを選択", "「추가」를 눌러 mp4 / mkv 등 선택", "Нажмите «Добавить» и выберите mp4 / mkv и др.", "Cliquez sur « Ajouter » pour choisir mp4 / mkv etc.", "Auf „Hinzufügen“ klicken und mp4 / mkv usw. wählen", "Haz clic en Añadir para elegir mp4 / mkv etc.", "Clique em Adicionar para escolher mp4 / mkv etc.", "Clicca Aggiungi per scegliere mp4 / mkv ecc.", "برای انتخاب mp4 / mkv و غیره روی «افزودن» بزنید"]),
    ("队列里还没有音频文件", ["No audio in queue", "キューに音声がありません", "대기열에 오디오가 없습니다", "В очереди нет аудио", "Aucun audio dans la file", "Keine Audiodateien in der Warteschlange", "No hay audio en la cola", "Nenhum áudio na fila", "Nessun audio in coda", "فایل صوتی در صف نیست"]),
    ("点「添加」选 mp3 / wav / m4a 等", ["Click Add to choose mp3 / wav / m4a etc.", "「追加」をクリックして mp3 / wav / m4a などを選択", "「추가」를 눌러 mp3 / wav / m4a 등 선택", "Нажмите «Добавить» и выберите mp3 / wav / m4a и др.", "Cliquez sur « Ajouter » pour choisir mp3 / wav / m4a etc.", "Auf „Hinzufügen“ klicken und mp3 / wav / m4a usw. wählen", "Haz clic en Añadir para elegir mp3 / wav / m4a etc.", "Clique em Adicionar para escolher mp3 / wav / m4a etc.", "Clicca Aggiungi per scegliere mp3 / wav / m4a ecc.", "برای انتخاب mp3 / wav / m4a و غیره روی «افزودن» بزنید"]),
    ("还没有转录任务。\n点右上角「新建」，选择本机音视频开始。", ["No transcription tasks yet.\nClick New above to choose local media.", "文字起こしタスクはまだありません。\n右上の「新規」から音声・動画を選択してください。", "아직 전사 작업이 없습니다.\n오른쪽 위 새로 만들기에서 로컬 미디어를 선택하세요.", "Задач расшифровки пока нет.\nНажмите «Новая» сверху и выберите локальный файл.", "Aucune transcription.\nCliquez sur Nouveau en haut pour choisir un média local.", "Noch keine Transkriptionen.\nOben auf Neu klicken und lokale Medien wählen.", "Aún no hay transcripciones.\nPulsa Nueva arriba y elige medios locales.", "Ainda não há transcrições.\nClique em Nova acima e escolha mídia local.", "Nessuna trascrizione.\nFai clic su Nuova in alto e scegli un file locale.", "هنوز کار رونویسی نیست.\nاز بالا روی جدید بزنید و رسانه محلی انتخاب کنید."]),
    ("修改后自动保存到原字幕文件（首次保存留 .bak）", ["Changes are saved to the original subtitle file (.bak on first save)", "変更は元の字幕ファイルに自動保存（初回は .bak）", "변경 사항은 원본 자막에 자동 저장（최초 저장 시 .bak）", "Изменения сохраняются в исходный файл (.bak при первом сохранении)", "Enregistrement automatique dans le fichier d’origine (.bak à la première fois)", "Änderungen werden in die Originaldatei gespeichert (.bak beim ersten Mal)", "Los cambios se guardan en el subtítulo original (.bak la primera vez)", "As alterações são salvas na legenda original (.bak na primeira vez)", "Le modifiche sono salvate nel file originale (.bak al primo salvataggio)", "تغییرات در فایل زیرنویس اصلی ذخیره میشوند (.bak در نخستین ذخیره)"]),
    ("只换当前这一处（就是带蓝边的那行）", ["Replace only the current match (the outlined row)", "現在の一致のみ置換（枠線の行）", "현재 일치 항목만 바꾸기（테두리 표시 줄）", "Заменить только текущее совпадение (строка с рамкой)", "Remplacer uniquement la correspondance actuelle (ligne encadrée)", "Nur aktuellen Treffer ersetzen (umrandete Zeile)", "Solo sustituir la coincidencia actual (fila resaltada)", "Substituir apenas a correspondência atual (linha destacada)", "Sostituisci solo la corrispondenza corrente (riga evidenziata)", "فقط مورد مطابق فعلی جایگزین شود (خط دارای کادر)"]),
    ("按当前范围替换所有命中", ["Replace all matches in the selected scope", "現在の範囲の一致をすべて置換", "선택 범위의 모든 일치 항목 바꾸기", "Заменить все совпадения в выбранной области", "Remplacer toutes les correspondances de la portée choisie", "Alle Treffer im gewählten Bereich ersetzen", "Sustituir todas las coincidencias del ámbito elegido", "Substituir todas as correspondências no escopo escolhido", "Sostituisci tutte le corrispondenze nell’ambito scelto", "جایگزینی همه موارد مطابق در دامنه انتخابشده"]),
    // ---- 字幕自检 ----
    ("检查", ["Check", "チェック", "검사", "Проверить", "Vérifier", "Prüfen", "Revisar", "Verificar", "Controlla", "بررسی"]),
    ("问题", ["Issues", "問題", "문제", "Проблемы", "Problèmes", "Probleme", "Problemas", "Problemas", "Problemi", "مشکل ها"]),
    ("字幕检查通过", ["No subtitle problems found", "字幕に問題はありません", "자막에 문제가 없습니다", "Проблем в субтитрах нет", "Aucun problème détecté", "Keine Probleme gefunden", "Sin problemas en los subtítulos", "Nenhum problema nas legendas", "Nessun problema nei sottotitoli", "مشکلی در زیرنویس پیدا نشد"]),
    ("时间倒置", ["Reversed times", "時間が逆", "시간 역전", "Время задом наперёд", "Temps inversés", "Zeiten vertauscht", "Tiempos invertidos", "Tempos invertidos", "Tempi invertiti", "زمان معکوس"]),
    ("与上一句重叠", ["Overlaps the line above", "前の文と重なる", "이전 줄과 겹침", "Перекрывается с предыдущей", "Chevauche la ligne précédente", "Überlappt die Zeile darüber", "Se solapa con la anterior", "Sobreposta à anterior", "Sovrapposta alla precedente", "با جمله بالایی همپوشانی دارد"]),
    ("时长过短", ["Too short", "短すぎる", "너무 짧음", "Слишком коротко", "Trop court", "Zu kurz", "Demasiado corto", "Muito curto", "Troppo corto", "خیلی کوتاه"]),
    ("时长过长", ["Too long", "長すぎる", "너무 김", "Слишком длинно", "Trop long", "Zu lang", "Demasiado largo", "Muito longo", "Troppo lungo", "خیلی بلند"]),
    ("与上一句重复", ["Same as the line above", "前の文と同じ", "이전 줄과 같음", "Повтор предыдущей", "Identique à la ligne précédente", "Gleich wie die Zeile darüber", "Igual que la anterior", "Igual à anterior", "Uguale alla precedente", "مثل جمله بالایی"]),
    ("每秒字数过多", ["Too dense", "文字が多すぎる", "글자가 너무 많음", "Слишком плотно", "Trop dense", "Zu dicht", "Demasiado denso", "Denso demais", "Troppo denso", "متن بیش از حد فشرده"]),
    // ---- 0.8.0 补漏：字幕表视图切换、识图轨里的右键项 ----
    ("时间轴", ["Timeline", "タイムライン", "타임라인", "Таймлайн", "Timeline", "Zeitleiste", "Línea de tiempo", "Linha do tempo", "Timeline", "خط زمان"]),
    ("识图", ["Read frame", "画像を読む", "화면 인식", "Распознать кадр", "Lire l'image", "Bild lesen", "Leer imagen", "Ler imagem", "Leggi immagine", "خواندن تصویر"]),
    ("没有这条", ["No such line", "該当なし", "항목 없음", "Нет такой строки", "Aucune ligne", "Keine solche Zeile", "Sin esa línea", "Sem essa linha", "Nessuna riga", "چنین خطی نیست"]),
    ("删除这条", ["Delete this line", "この行を削除", "이 줄 삭제", "Удалить строку", "Supprimer la ligne", "Zeile löschen", "Eliminar línea", "Excluir linha", "Elimina riga", "حذف این خط"]),
    ("这条没翻译", ["Not translated", "未翻訳", "번역 없음", "Без перевода", "Non traduit", "Nicht übersetzt", "Sin traducir", "Sem tradução", "Non tradotto", "ترجمه نشده"]),
    ("（没有字幕文件，这份关掉就不留了）", ["(No subtitle file — this track is gone once closed)", "（字幕ファイルがないため、閉じると残りません）", "（자막 파일이 없어 닫으면 사라집니다）", "(Файла субтитров нет — при закрытии не сохранится)", "(Pas de fichier de sous-titres — perdu à la fermeture)", "(Keine Untertiteldatei — beim Schließen verloren)", "(Sin archivo de subtítulos: se pierde al cerrar)", "(Sem arquivo de legendas: some ao fechar)", "(Nessun file di sottotitoli: si perde alla chiusura)", "(بدون فایل زیرنویس، با بستن از بین می رود)"]),
    ("· 导出的就是当前字幕文件，画面文字轨没并进去（会显示两遍）", ["· The export is the current subtitle file; the screen-text track is not merged in (it would show twice)", "· 書き出すのは今の字幕ファイルのみ。画面文字トラックは併合されません（二重表示になるため）", "· 지금 자막 파일만 내보냅니다. 화면 글자 트랙은 합치지 않습니다(두 번 보임)", "· Экспорт — текущий файл субтитров; дорожка текста в кадре не сливается (иначе задвоится)", "· L'export est le fichier de sous-titres actuel ; la piste texte à l'écran n'est pas fusionnée (doublon)", "· Export ist die aktuelle Untertiteldatei; die Bildtext-Spur wird nicht eingemischt (sonst doppelt)", "· La exportación es el archivo actual; la pista de texto en pantalla no se fusiona (se vería dos veces)", "· A exportação é o arquivo atual; a faixa de texto na tela não é mesclada (apareceria duas vezes)", "· L'export è il file attuale; la traccia testo a schermo non viene unita (si vedrebbe doppio)", "· خروجی همان فایل زیرنویس فعلی است؛ لایه متن تصویر ادغام نمی شود (دو بار دیده می شود)"]),
    ("转录：在右侧列表里右键那个视频 →「转录」", ["Transcribe: right-click the video in the list → Transcribe", "文字起こし：右の一覧で動画を右クリック →「文字起こし」", "전사: 오른쪽 목록에서 영상 우클릭 → 전사", "Расшифровка: правый клик по видео в списке → «Расшифровать»", "Transcription : clic droit sur la vidéo dans la liste → Transcrire", "Transkription: Rechtsklick auf das Video in der Liste → Transkribieren", "Transcribir: clic derecho en el vídeo de la lista → Transcribir", "Transcrever: clique com o botão direito no vídeo da lista → Transcrever", "Trascrivi: clic destro sul video nell'elenco → Trascrivi", "رونویسی: در فهرست روی ویدیو راست کلیک کنید → رونویسی"]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_is_the_identity_mapping() {
        let _guard = LANG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_current("zh");
        assert_eq!(tr("设置"), "设置");
        assert_eq!(tr("没有这条"), "没有这条");
    }

    #[test]
    fn every_table_row_has_all_translations() {
        let keys = all_keys();
        assert_eq!(keys.len(), TABLE.len());
        for (i, key) in keys.iter().enumerate() {
            assert!(!keys[..i].contains(key), "重复的翻译 key：{key}");
        }
        for (key, vals) in TABLE {
            assert_eq!(vals.len(), LANGS.len() - 1, "「{key}」的译文列数不对");
            for v in vals {
                assert!(!v.trim().is_empty(), "「{key}」有空译文");
            }
        }
    }

    static LANG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn english_switches_and_unknown_keys_fall_back() {
        let _guard = LANG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_current("en");
        assert_eq!(tr("任务中心"), "Tasks");
        assert_eq!(tr("这条还没进表"), "这条还没进表");
        set_current("zh");
    }

    #[test]
    fn auto_resolves_to_a_known_language() {
        let code = resolve("auto");
        assert!(LANGS.iter().any(|(c, _)| *c == code), "auto 应落到支持的语言上");
        assert_eq!(resolve("ja"), "ja");
        assert_eq!(resolve("klingon"), "zh");
    }

    #[test]
    fn farsi_is_reshaped_into_visual_order() {
        let _guard = LANG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_current("fa");
        let s = tr("设置");
        assert_ne!(s, "设置", "波斯语应当换成译文");
        // 呈现形码位：证明连写已按上下文选好，不依赖渲染器做整形
        assert!(
            s.chars().any(|c| ('\u{FE70}'..='\u{FEFF}').contains(&c)),
            "波斯语译文里应当出现呈现形字符：{s}"
        );
        // 同一个键只算一次，指针要稳定（tr 返回 &'static str）
        assert!(std::ptr::eq(s, tr("设置")), "波斯语译文应当缓存");
        set_current("zh");
    }

    #[test]
    fn farsi_keeps_latin_words_readable() {
        let _guard = LANG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_current("fa");
        // 含拉丁词时，拉丁段不该被反转
        let s = tr("关于 SubPlayer");
        assert!(s.contains("SubPlayer"), "拉丁词不能被打乱：{s}");
        set_current("zh");
    }
}
