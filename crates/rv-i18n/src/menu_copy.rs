//! Native OS and in-window (`MonoAppMenuBar`) menu copy across all 10 supported locales.

use rv_core::{ColumnId, Locale};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnLabels {
    pub title: &'static str,
    pub artist: &'static str,
    pub album: &'static str,
    pub album_artist: &'static str,
    pub genre: &'static str,
    pub track_no: &'static str,
    pub disc_no: &'static str,
    pub year: &'static str,
    pub format: &'static str,
    pub duration: &'static str,
    pub cover: &'static str,
    pub sample_spec: &'static str,
    pub bitrate: &'static str,
    pub size: &'static str,
    pub path: &'static str,
    pub added_at: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuCopy {
    pub app_name: &'static str,
    pub about: &'static str,
    pub settings: &'static str,
    pub services: &'static str,
    pub hide: &'static str,
    pub hide_others: &'static str,
    pub unhide: &'static str,
    pub quit: &'static str,
    pub file: &'static str,
    pub add_folder: &'static str,
    pub add_files: &'static str,
    pub add_cue: &'static str,
    pub new_list: &'static str,
    pub new_watched_list: &'static str,
    pub rename_list: &'static str,
    pub duplicate_list: &'static str,
    pub delete_list: &'static str,
    pub remove_selected: &'static str,
    pub close_window: &'static str,
    pub edit: &'static str,
    pub undo: &'static str,
    pub redo: &'static str,
    pub cut: &'static str,
    pub copy: &'static str,
    pub paste: &'static str,
    pub select_all: &'static str,
    pub undo_tag_edit: &'static str,
    pub find_in_library: &'static str,
    pub command_palette: &'static str,
    pub audio: &'static str,
    pub play_pause: &'static str,
    pub stop: &'static str,
    pub prev_track: &'static str,
    pub next_track: &'static str,
    pub playback_order: &'static str,
    pub mode_sequential: &'static str,
    pub mode_repeat_all: &'static str,
    pub mode_repeat_one: &'static str,
    pub mode_shuffle: &'static str,
    pub toggle_mute: &'static str,
    pub dsp_window: &'static str,
    pub enable_dsp: &'static str,
    pub view: &'static str,
    pub edit_layout: &'static str,
    pub column_labels: ColumnLabels,
    pub reset_layout: &'static str,
    pub appearance: &'static str,
    pub theme_system: &'static str,
    pub theme_light: &'static str,
    pub theme_dark: &'static str,
    pub language: &'static str,
    pub reload: &'static str,
    pub dev_tools: &'static str,
    pub toggle_fullscreen: &'static str,
    pub window_menu: &'static str,
    pub minimize: &'static str,
    pub zoom: &'static str,
    pub front: &'static str,
    pub help: &'static str,
    pub welcome_walkthrough: &'static str,
}

impl ColumnLabels {
    pub const fn get(self, column: ColumnId) -> &'static str {
        match column {
            ColumnId::Title => self.title,
            ColumnId::Artist => self.artist,
            ColumnId::Album => self.album,
            ColumnId::AlbumArtist => self.album_artist,
            ColumnId::Genre => self.genre,
            ColumnId::TrackNo => self.track_no,
            ColumnId::DiscNo => self.disc_no,
            ColumnId::Year => self.year,
            ColumnId::Format => self.format,
            ColumnId::Duration => self.duration,
            ColumnId::Cover => self.cover,
            ColumnId::SampleSpec => self.sample_spec,
            ColumnId::Bitrate => self.bitrate,
            ColumnId::Size => self.size,
            ColumnId::Path => self.path,
            ColumnId::AddedAt => self.added_at,
        }
    }
}

const fn parse_copy(raw: &'static str) -> MenuCopy {
    let mut s = [""; 74];
    let bytes = raw.as_bytes();
    let (mut i, mut start, mut slot) = (0, 0, 0);
    while i <= bytes.len() {
        if i == bytes.len() || bytes[i] == b'|' {
            let (_, tail) = raw.split_at(start);
            let (piece, _) = tail.split_at(i - start);
            s[slot] = piece;
            slot += 1;
            start = i + 1;
        }
        i += 1;
    }
    assert!(slot == 74);
    MenuCopy {
        app_name: "Reelvox",
        about: s[0],
        settings: s[1],
        services: s[2],
        hide: s[3],
        hide_others: s[4],
        unhide: s[5],
        quit: s[6],
        file: s[7],
        add_folder: s[8],
        add_files: s[9],
        add_cue: s[10],
        new_list: s[11],
        new_watched_list: s[12],
        rename_list: s[13],
        duplicate_list: s[14],
        delete_list: s[15],
        remove_selected: s[16],
        close_window: s[17],
        edit: s[18],
        undo: s[19],
        redo: s[20],
        cut: s[21],
        copy: s[22],
        paste: s[23],
        select_all: s[24],
        undo_tag_edit: s[25],
        find_in_library: s[26],
        command_palette: s[27],
        audio: s[28],
        play_pause: s[29],
        stop: s[30],
        prev_track: s[31],
        next_track: s[32],
        playback_order: s[33],
        mode_sequential: s[34],
        mode_repeat_all: s[35],
        mode_repeat_one: s[36],
        mode_shuffle: s[37],
        toggle_mute: s[38],
        dsp_window: s[39],
        enable_dsp: s[40],
        view: s[41],
        edit_layout: s[42],
        column_labels: ColumnLabels {
            title: s[43],
            artist: s[44],
            album: s[45],
            album_artist: s[46],
            genre: s[47],
            track_no: s[48],
            disc_no: s[49],
            year: s[50],
            format: s[51],
            duration: s[52],
            cover: s[53],
            sample_spec: s[54],
            bitrate: s[55],
            size: s[56],
            path: s[57],
            added_at: s[58],
        },
        reset_layout: s[59],
        appearance: s[60],
        theme_system: s[61],
        theme_light: s[62],
        theme_dark: s[63],
        language: s[64],
        reload: s[65],
        dev_tools: s[66],
        toggle_fullscreen: s[67],
        window_menu: s[68],
        minimize: s[69],
        zoom: s[70],
        front: s[71],
        help: s[72],
        welcome_walkthrough: s[73],
    }
}

const COPIES: [MenuCopy; 10] = [
    // ENUS
    parse_copy(concat!(
        "About Reelvox|Settings…|Services|Hide Reelvox|Hide Others|Show All",
        "|Quit Reelvox|File|Add Folder…|Add Files…|Add .cue Sheet…|New Playlist|New Watched Folder List…",
        "|Rename Active List|Duplicate Active List|Delete Active List",
        "|Remove Selected from Playlist|Close Window|Edit|Undo|Redo|Cut|Copy|Paste|Select All",
        "|Undo Last Tag Edit|Find in Playlist|Command Palette…|Audio|Play / Pause|Stop",
        "|Previous Track|Next Track|Playback Order|Sequential|Repeat List|Repeat Track",
        "|Shuffle|Mute / Unmute|DSP…|Enable DSP|View|Edit Layout|Title|Artist|Album",
        "|Album artist|Genre|Track #|Disc #|Year|Format|Duration|Cover|Sample rate|Bitrate|Size",
        "|Path|Added|Reset Layout|Appearance|System|Light|Dark|Language|Reload",
        "|Toggle Developer Tools|Toggle Full Screen|Window|Minimize|Zoom|Bring All to Front|Help",
        "|Welcome Walkthrough",
    )),
    // ZHHANS
    parse_copy(concat!(
        "关于 Reelvox|设置…|服务|隐藏 Reelvox|隐藏其他|全部显示|退出 Reelvox|文件|添加文件夹…|添加音频文件…|添加 .cue 分轨…",
        "|新建自定义列表|新建监听文件夹列表…|重命名当前列表|创建当前列表副本|删除当前列表|从当前列表移除已选|关闭窗口|编辑|撤销|重做|剪切|拷贝|粘贴|全选|撤销上次标签修改|在列表中查找|命令面板…",
        "|音频|播放 / 暂停|停止|上一首|下一首|播放顺序|顺序播放|列表循环|单曲循环|随机播放|静音 / 取消静音|DSP…|启用 DSP|视图|编辑布局",
        "|标题|艺术家|专辑|专辑艺术家|流派|音轨号|碟片号|年份|格式|时长|封面|采样率/位深|码率|文件大小|文件路径|添加时间|重置布局",
        "|外观|跟随系统|浅色|深色|语言|重新加载|切换开发者工具|进入/退出全屏|窗口|最小化|缩放|前置全部窗口|帮助|欢迎向导",
    )),
    // ZHHANTHK
    parse_copy(concat!(
        "關於 Reelvox|設定…|服務|隱藏 Reelvox|隱藏其他|顯示全部|結束 Reelvox|檔案|加入資料夾…|加入音訊檔案…|加入 .cue 分軌表…",
        "|新增自訂清單|新增監聽資料夾清單…|重新命名目前清單|複製目前清單|刪除目前清單|從目前清單移除已選曲目|關閉視窗|編輯|還原|重做|剪下|複製|貼上|全選|還原上次標籤修改|在清單中尋找",
        "|指令面板…|音訊|播放 / 暫停|停止|上一首|下一首|播放次序|順序播放|清單循環|單曲循環|隨機播放|靜音 / 取消靜音|DSP…|啟用 DSP|檢視|編輯版面",
        "|歌名|歌手|專輯|專輯歌手|曲風|音軌編號|碟片編號|年份|格式|時長|封面|取樣率/位深|位元率|檔案大小",
        "|檔案路徑|加入日期|重設版面|外觀|跟隨系統|淺色|深色|語言|重新載入|切換開發者工具|進入/離開全螢幕|視窗|縮至最小|縮放|將所有視窗移至最前|幫助|歡迎導覽",
    )),
    // ZHHANTTW
    parse_copy(concat!(
        "關於 Reelvox|設定…|服務|隱藏 Reelvox|隱藏其他|全部顯示|結束 Reelvox|檔案|加入資料夾…|加入音訊檔案…|加入 .cue 分軌表…",
        "|新增自訂清單|新增監聽資料夾清單…|重新命名目前清單|建立目前清單副本|刪除目前清單|從目前清單移除已選項目|關閉視窗|編輯|復原|重做|剪下|拷貝|貼上|全選|復原上次標籤修改|在清單中尋找",
        "|指令面板…|音訊|播放 / 暫停|停止|上一首|下一首|播放順序|循序播放|清單循環|單曲循環|隨機播放|靜音 / 取消靜音|DSP…|啟用 DSP|顯示方式|編輯版面配置",
        "|曲名|演出者|專輯|專輯演出者|類型|音軌編號|光碟編號|年份|格式|時間|封面|取樣率/位深|位元率",
        "|檔案大小|檔案路徑|加入日期|重設版面配置|外觀|跟隨系統|淺色|深色|語言|重新載入|切換開發者工具|進入/退出全螢幕|視窗|縮到最小|縮放|將全部視窗移至最前|輔助說明",
        "|歡迎導覽",
    )),
    // JA
    parse_copy(concat!(
        "Reelvox について|設定…|サービス|Reelvox を非表示|ほかを非表示|すべてを表示|Reelvox を終了|ファイル|フォルダを追加…",
        "|ファイルを追加…|.cue シートを追加…|新規プレイリスト|フォルダ監視リストを作成…|現在のリスト名を変更|現在のリストを複製|現在のリストを削除|選択項目をリストから除外|ウィンドウを閉じる|編集",
        "|元に戻す|やり直す|切り取り|コピー|貼り付け|すべてを選択|直前のタグ編集を元に戻す|リスト内を検索|コマンドパレット…|オーディオ|再生 / 一時停止|停止|前の曲|次の曲",
        "|再生順序|連続再生|リストをリピート|1曲リピート|シャッフル|ミュート切替|DSP…|DSP を有効化|表示|レイアウトを編集|曲名|アーティスト|アルバム|アルバムアーティスト|ジャンル|トラック|ディスク|年|形式|時間|カバー",
        "|サンプル仕様|ビットレート|サイズ|パス|追加日|レイアウトをリセット|外観|システム|ライト|ダーク|言語|再読み込み|開発者ツール切替|フルスクリーン切替|ウィンドウ",
        "|しまう|拡大/縮小|すべてを手前に移動|ヘルプ|ようこそガイド",
    )),
    // KO
    parse_copy(concat!(
        "Reelvox 정보|설정…|서비스|Reelvox 가리기|기타 가리기|모두 보기|Reelvox 종료|파일|폴더 추가…|파일 추가…",
        "|.cue 큐 시트 추가…|새 재생목록|폴더 감시 목록 만들기…|현재 목록 이름 바꾸기|현재 목록 복제|현재 목록 삭제|선택 항목을 재생목록에서 제거|창 닫기|편집|실행 취소",
        "|다시 실행|오려두기|복사|붙여넣기|전체 선택|최근 태그 수정 되돌리기|목록에서 검색|명령 팔레트…|오디오|재생 / 일시정지|정지|이전 트랙|다음 트랙",
        "|재생 순서|순차 재생|목록 반복|한 곡 반복|셔플|음소거 전환|DSP…|DSP 활성화|보기|레이아웃 편집|제목|아티스트|앨범|앨범 아티스트|장르|트랙 번호|디스크 번호|연도|포맷|재생 시간|커버|샘플레이트|비트레이트|크기",
        "|경로|추가된 날짜|레이아웃 초기화|화면 모드|시스템 설정|라이트|다크|언어|새로 고침|개발자 도구 전환|전체 화면 전환|윈도우|최소화|확대/축소",
        "|모두 앞으로 가져오기|도움말|시작 가이드",
    )),
    // AR
    parse_copy(concat!(
        "حول Reelvox|الإعدادات…|الخدمات|إخفاء Reelvox|إخفاء الباقي|إظهار الكل",
        "|إنهاء Reelvox|ملف|إضافة مجلد…|إضافة ملفات…|إضافة ملف .cue…|قائمة تشغيل جديدة|قائمة مراقبة مجلد…",
        "|إعادة تسمية القائمة الحالية|تكرار القائمة الحالية|حذف القائمة الحالية",
        "|إزالة المحدد من القائمة|إغلاق النافذة|تحرير|تراجع|إعادة|قص|نسخ|لصق|تحديد الكل",
        "|تراجع عن آخر تعديل للوسوم|بحث في القائمة|لوحة الأوامر…|الصوت|تشغيل / إيقاف مؤقت|إيقاف",
        "|المقطع السابق|المقطع التالي|ترتيب التشغيل|متسلسل|تكرار القائمة|تكرار المقطع|خلط",
        "|كتم / إلغاء الكتم|DSP…|تفعيل DSP|عرض|تحرير التخطيط|العنوان|الفنان|الألبوم",
        "|فنان الألبوم|النوع|رقم المقطع|رقم القرص|السنة|الصيغة|المدة|الغلاف|معدل العينة|معدل البت",
        "|الحجم|المسار|تاريخ الإضافة|إعادة ضبط التخطيط|المظهر|حسب النظام|فاتح|داكن|اللغة",
        "|إعادة التحميل|أدوات المطور|تبديل ملء الشاشة|النافذة|تصغير|تكبير/تصغير|إحضار الكل للأمام",
        "|مساعدة|جولة الترحيب",
    )),
    // ES
    parse_copy(concat!(
        "Acerca de Reelvox|Ajustes…|Servicios|Ocultar Reelvox",
        "|Ocultar otros|Mostrar todo|Salir de Reelvox|Archivo|Añadir carpeta…|Añadir archivos…",
        "|Añadir hoja .cue…|Nueva lista|Nueva lista de carpeta vigilada…|Renombrar lista actual|Duplicar lista actual",
        "|Eliminar lista actual|Quitar selección de la lista|Cerrar ventana|Edición|Deshacer",
        "|Rehacer|Cortar|Copiar|Pegar|Seleccionar todo|Deshacer última edición de etiquetas",
        "|Buscar en la lista|Paleta de comandos…|Audio|Reproducir / Pausar|Detener",
        "|Pista anterior|Pista siguiente|Orden de reproducción|Secuencial|Repetir lista",
        "|Repetir pista|Aleatorio|Silenciar / Reactivar audio|DSP…|Activar DSP|Ver|Editar diseño|Título|Artista|Álbum|Artista del álbum",
        "|Género|N.º pista|N.º disco|Año|Formato|Duración|Carátula|Muestreo|Tasa de bits|Tamaño",
        "|Ruta|Añadido|Restablecer diseño|Apariencia|Sistema|Claro|Oscuro|Idioma|Recargar",
        "|Herramientas de desarrollo|Pantalla completa|Ventana|Minimizar|Zoom",
        "|Traer todo al frente|Ayuda|Guía de bienvenida",
    )),
    // FR
    parse_copy(concat!(
        "À propos de Reelvox|Réglages…|Services|Masquer Reelvox",
        "|Masquer les autres|Tout afficher|Quitter Reelvox|Fichier|Ajouter un dossier…",
        "|Ajouter des fichiers…|Ajouter une feuille .cue…|Nouvelle playlist|Nouvelle liste de dossier surveillé…",
        "|Renommer la liste active|Dupliquer la liste active|Supprimer la liste active",
        "|Retirer la sélection de la liste|Fermer la fenêtre|Édition|Annuler|Rétablir|Couper",
        "|Copier|Coller|Tout sélectionner|Annuler la dernière modification de tags",
        "|Rechercher dans la liste|Palette de commandes…|Audio|Lecture / Pause|Arrêter",
        "|Morceau précédent|Morceau suivant|Ordre de lecture|Séquentiel|Répéter la liste",
        "|Répéter le morceau|Aléatoire|Couper / Rétablir le son|DSP…|Activer le DSP|Présentation|Modifier l'agencement|Titre|Artiste",
        "|Album|Artiste de l'album|Genre|N° piste|N° disque|Année|Format|Durée|Pochette",
        "|Échantillonnage|Débit|Taille|Chemin|Ajouté|Réinitialiser l'agencement|Apparence|Système",
        "|Clair|Sombre|Langue|Recharger|Outils de développement|Plein écran|Fenêtre|Réduire",
        "|Agrandir|Tout ramener au premier plan|Aide|Visite de bienvenue",
    )),
    // RU
    parse_copy(concat!(
        "О программе Reelvox|Настройки…|Службы|Скрыть Reelvox",
        "|Скрыть остальные|Показать все|Завершить Reelvox|Файл|Добавить папку…|Добавить файлы…",
        "|Добавить файл .cue…|Новый плейлист|Новый отслеживаемый список…|Переименовать текущий список",
        "|Дублировать текущий список|Удалить текущий список|Убрать выбранное из списка",
        "|Закрыть окно|Правка|Отменить|Повторить|Вырезать|Копировать|Вставить|Выбрать все",
        "|Отменить последнюю правку тегов|Найти в списке|Палитра команд…|Аудио",
        "|Воспроизвести / Пауза|Стоп|Предыдущий трек|Следующий трек|Порядок воспроизведения",
        "|По порядку|Повтор списка|Повтор трека|Перемешать|Выключить / Включить звук|DSP…|Включить DSP|Вид",
        "|Изменить макет|Название|Исполнитель|Альбом",
        "|Исполнитель альбома|Жанр|Трек №|Диск №|Год|Формат|Длительность|Обложка|Дискретизация",
        "|Битрейт|Размер|Путь|Добавлено|Сбросить макет|Оформление|Системная|Светлая|Тёмная|Язык",
        "|Перезагрузить|Инструменты разработчика|Полноэкранный режим|Окно|Свернуть|Масштаб",
        "|Все окна на передний план|Справка|Приветственное руководство",
    )),
];

pub fn menu_copy(locale: Locale) -> &'static MenuCopy {
    let idx = match locale {
        Locale::EnUs => 0,
        Locale::ZhHans => 1,
        Locale::ZhHantHk => 2,
        Locale::ZhHantTw => 3,
        Locale::Ja => 4,
        Locale::Ko => 5,
        Locale::Ar => 6,
        Locale::Es => 7,
        Locale::Fr => 8,
        Locale::Ru => 9,
    };
    &COPIES[idx]
}

pub fn column_label(locale: Locale, column: ColumnId) -> &'static str {
    menu_copy(locale).column_labels.get(column)
}
