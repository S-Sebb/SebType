//! Unified `en`, `zh-Hans`, `zh-Hant`, and `ja` localization catalog shared across Linux,
//! Windows, and Android, keeping wording aligned with `pc/configurator/lang/{zh,ja}/LC_MESSAGES/sebtype-configurator.po`.

use crate::model::{Msg, ReadyCheck, ReadyCheckKind, SyncCheck};

/// Active UI locale driving both translated strings and `rune::text::set_language(...)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    En,
    ZhHans,
    ZhHant,
    Ja,
}

impl Locale {
    /// Parses a BCP-47 / POSIX locale tag (e.g. `"zh-TW"`, `"zh_CN.UTF-8"`, `"ja-JP"`, `"en"`).
    pub fn from_tag(tag: &str) -> Self {
        let lower = tag.trim().to_ascii_lowercase().replace('_', "-");
        if lower.starts_with("ja") {
            Self::Ja
        } else if lower.starts_with("zh") {
            if lower.contains("hant")
                || lower.starts_with("zh-tw")
                || lower.starts_with("zh-hk")
                || lower.starts_with("zh-mo")
            {
                Self::ZhHant
            } else {
                Self::ZhHans
            }
        } else {
            Self::En
        }
    }

    /// Exact BCP-47 language tag passed to `rune::text::set_language(Some(...))` for regional CJK
    /// glyph selection (Phase 0 §2.4).
    pub const fn bcp47(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhHans => "zh-Hans",
            Self::ZhHant => "zh-Hant",
            Self::Ja => "ja",
        }
    }

    /// Short legacy code (`"en"`, `"zh"`, `"ja"`).
    pub const fn short_code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhHans | Self::ZhHant => "zh",
            Self::Ja => "ja",
        }
    }
}

/// Translation catalog entry `(en, zh, ja)` used for external string lookup (e.g. update
/// notifications) and exhaustiveness unit testing.
pub const CATALOG: &[(&str, &str, &str)] = &[
    ("Noun", "名词", "名詞"),
    ("Proper noun", "专有名词", "固有名詞"),
    ("Person", "人名", "人名"),
    ("Place", "地名", "地名"),
    ("Organization", "组织", "組織"),
    ("Emoticon", "颜文字", "顔文字"),
    ("SebType settings", "SebType 设置", "SebType 設定"),
    ("SebType Configurator", "SebType 设置", "SebType 設定"),
    ("Languages", "语言", "言語"),
    ("Keyboard", "键盘", "キーボード"),
    ("Theme", "主题", "テーマ"),
    ("Privacy", "隐私", "プライバシー"),
    ("Sync & backup", "同步与备份", "同期とバックアップ"),
    ("About", "关于", "情報"),
    ("Applied", "已应用", "適用しました"),
    (
        "Applied · 中文 redeployed",
        "已应用 · 中文已重新部署",
        "適用しました · 中文を再デプロイしました",
    ),
    (
        "Applied · 日本語 takes it from the next time you type",
        "已应用，日语下次输入时生效",
        "適用しました · 日本語は次の入力から反映されます",
    ),
    (
        "Applied · from the next time the candidate window opens",
        "已应用 · 下次打开候选窗时生效",
        "適用しました · 次に候補ウィンドウを開いたときから反映されます",
    ),
    (
        "Saved · 中文 redeployed",
        "已保存 · 中文已重新部署",
        "保存しました · 中文を再デプロイしました",
    ),
    (
        "Saved · 日本語 takes it from the next time you type",
        "已保存，日语下次输入时生效",
        "保存しました · 日本語は次の入力から反映されます",
    ),
    (
        "Deleted · 中文 redeployed",
        "已删除 · 中文已重新部署",
        "削除しました · 中文を再デプロイしました",
    ),
    ("Deleted", "已删除", "削除しました"),
    (
        "No learned words",
        "没有已学的词",
        "学習した単語はありません",
    ),
    (
        "Learned words forgotten",
        "已忘记学到的词",
        "学習した単語を消去しました",
    ),
    ("Exported to {}", "已导出到 {}", "{} にエクスポートしました"),
    ("Imported", "已导入", "インポートしました"),
    (
        "This file wasn't exported by SebType Configurator",
        "这不是 SebType 设置导出的文件",
        "これは SebType 設定でエクスポートしたファイルではありません",
    ),
    (
        "Pinyin letters only",
        "拼音只能包含字母",
        "ピンインは英字だけです",
    ),
    (
        "The reading must be hiragana",
        "读音只能用平假名",
        "読みはひらがなだけです",
    ),
    (
        "Not applied: {}",
        "没有应用：{}",
        "適用できませんでした：{}",
    ),
    (
        "Forget the words 中文（拼音） learned?",
        "忘记中文（拼音） 已学的词？",
        "中文（拼音） が学習した単語を消去しますか？",
    ),
    (
        "Forget the words 中文（五笔） learned?",
        "忘记中文（五笔） 已学的词？",
        "中文（五笔） が学習した単語を消去しますか？",
    ),
    (
        "Forget 日本語's typing history?",
        "清除日语的输入历史？",
        "日本語の入力履歴を消去しますか？",
    ),
    (
        "The words and order 中文（拼音） learned are deleted for good. Your own words stay.",
        "中文（拼音） 学到的词和顺序会被删除，无法恢复。你自己的词保留。",
        "中文（拼音） が学習した単語と順番は削除され、元に戻せません。自分で追加した単語は残ります。",
    ),
    (
        "The words and order 中文（五笔） learned are deleted for good. Your own words stay.",
        "中文（五笔） 学到的词和顺序会被删除，无法恢复。你自己的词保留。",
        "中文（五笔） が学習した単語と順番は削除され、元に戻せません。自分で追加した単語は残ります。",
    ),
    (
        "The words and order 日本語 learned are deleted for good. Your own words stay.",
        "日语学到的词条和词序会被永久清除，自定义词条不受影响。",
        "日本語が学習した単語と順番は削除され、元に戻せません。自分で追加した単語は残ります。",
    ),
    ("Cancel", "取消", "キャンセル"),
    ("Forget", "忘记", "消去"),
    ("Back", "返回", "戻る"),
    (
        "Wubi 86 · Pinyin fallback",
        "五笔86 · 拼音混输",
        "五筆86 · ピンイン混在",
    ),
    ("Romaji", "罗马字", "ローマ字入力"),
    ("The US keyboard", "美式键盘", "US キーボード"),
    (
        "Win+Space switches between the languages that are on, in this order. Use the arrows to reorder.",
        "按 Win+Space 在已开启的语言之间按此顺序切换。用箭头可调整顺序。",
        "Win+Space で、オンの言語をこの順に切り替えます。矢印で並べ替えます。",
    ),
    (
        "Win+Space switches between the first language and the other one you used last; pick the others from the tray menu. Use the arrows to reorder.",
        "按 Win+Space 在第一个语言和上次用的另一种语言之间切换，其他语言从托盘菜单选。用箭头可调整顺序。",
        "Win+Space で、最初の言語と前回使ったもう 1 つの言語を切り替えます。ほかの言語はトレイのメニューから選びます。矢印で並べ替えます。",
    ),
    ("Move {}", "移动 {}", "{} を移動"),
    ("Move up", "上移", "上へ移動"),
    ("Move down", "下移", "下へ移動"),
    ("Default characters", "默认字形", "既定の字体"),
    (
        "Ctrl+Shift+F switches at any time",
        "随时可按 Ctrl+Shift+F 切换",
        "Ctrl+Shift+F でいつでも切り替え",
    ),
    ("Full-width punctuation", "全角标点", "全角句読点"),
    (
        "，。？ instead of , . ?",
        "输入 ，。？ 而不是 , . ?",
        ", . ? の代わりに ，。？",
    ),
    ("Emoji in candidates", "候选词中显示表情", "候補に絵文字"),
    (
        "An emoji next to words that have one",
        "在有对应表情的词旁显示表情",
        "絵文字がある単語の横に絵文字を表示",
    ),
    ("Fuzzy pinyin", "模糊拼音", "あいまいピンイン"),
    ("Off", "关", "オフ"),
    ("My words", "我的词语", "自分の単語"),
    (
        "Your own words, first when you type their pinyin",
        "你自己的词，输入其拼音时排在首位",
        "自分で追加した単語。そのピンインで最初に出ます",
    ),
    ("Half-width space", "半角空格", "半角スペース"),
    (
        "Space always types a half-width space",
        "空格键总是输入半角空格",
        "スペースキーで常に半角スペースを入力",
    ),
    (
        "Your own words, first when you type their reading",
        "你自己的词，输入其读音时排在首位",
        "自分で追加した単語。その読みで最初に出ます",
    ),
    (
        "The system's US keyboard",
        "系统美式键盘",
        "システムの US キーボード",
    ),
    (
        "English on the PC is the plain keyboard, without SebType's extras",
        "电脑上的英文是普通键盘输入，没有 SebType 的额外功能",
        "PC の英語は普通のキーボード入力で、SebType の追加機能はありません",
    ),
    (
        "Sounds that are easy to mix up count as one, so zi also gives 知.",
        "把容易混淆的音当作同一个音，例如打 zi 也能出“知”。",
        "混同しやすい音を同じ音として扱います。例えば zi でも「知」が出ます。",
    ),
    (
        "Your own words, such as names. They come first when you type their pinyin.",
        "你自己的词，例如名字。输入它的拼音时，它排在第一位。",
        "名前など、自分で追加する単語です。そのピンインを入力すると最初に出ます。",
    ),
    ("Word, e.g. {}", "词语，例如 {}", "単語（例：{}）"),
    ("Pinyin, e.g. {}", "拼音，例如 {}", "ピンイン（例：{}）"),
    ("Add", "添加", "追加"),
    ("Delete", "删除", "削除"),
    (
        "My words changed; try again",
        "我的词语已有变动，请再试一次",
        "自分の単語が変わりました。もう一度お試しください",
    ),
    (
        "That word was removed meanwhile; your change is in Add",
        "这个词语刚被删除；你的修改已放在“添加”里",
        "その単語は削除されていました。変更内容は「追加」欄にあります",
    ),
    ("Edit", "编辑", "編集"),
    ("Pinyin", "拼音", "ピンイン"),
    (
        "Search: word or pinyin",
        "搜索：词语或拼音",
        "検索：単語またはピンイン",
    ),
    (
        "Search: word or reading",
        "搜索：单词或读音",
        "検索：単語または読み",
    ),
    (
        "Your own Japanese words. Readings are in hiragana, e.g. {}.",
        "你自己的日语词语。读音用平假名，例如 {}。",
        "自分で追加する日本語の単語です。読みはひらがなで入力します（例：{}）。",
    ),
    ("Reading (hiragana)", "读音（平假名）", "読み（ひらがな）"),
    ("Word", "词语", "単語"),
    ("Candidate window", "候选窗", "候補ウィンドウ"),
    ("Candidates per page", "每页候选词", "1 ページの候補数"),
    ("中文 and 日本語", "中文和日语", "中文と日本語"),
    ("Layout", "排列", "並び"),
    ("Horizontal", "横排", "横"),
    ("Vertical", "竖排", "縦"),
    ("Font size", "字号", "文字サイズ"),
    (
        "Pinyin above the candidates",
        "拼音显示在候选词上方",
        "ピンインを候補の上に表示",
    ),
    (
        "中文 · Off: in the text you type into",
        "中文 · 关闭时显示在正在输入的文字中",
        "中文 · オフにすると入力中の文字の中に表示",
    ),
    ("Shortcuts", "快捷键", "ショートカット"),
    (
        "Switch language: EN → 中 → 日",
        "切换语言 EN → 中 → 日",
        "言語の切り替え EN → 中 → 日",
    ),
    (
        "Switch language: EN ⇄ the last 中 or 日",
        "切换语言 EN ⇄ 上次的 中 或 日",
        "言語の切り替え EN ⇄ 前回の 中 か 日",
    ),
    (
        "English letters in 中文 or 日本語",
        "在中文或日语中输入英文字母",
        "中文・日本語で英字を入力",
    ),
    (
        "Tap Shift on its own",
        "单独轻按一下 Shift",
        "Shift だけを短く押す",
    ),
    ("System style", "系统样式", "システムのスタイル"),
    (
        "The candidate windows of 中文 and 日本語 both use this style.",
        "中文和日语的候选窗都使用此样式。",
        "中文と日本語の候補ウィンドウはどちらもこのスタイルです。",
    ),
    ("Learn from my typing", "从我的输入中学习", "入力から学習"),
    (
        "中文 and 日本語 remember the words you pick and put them first next time",
        "中文和日语会记住你的选词习惯，优先排在前面",
        "中文と日本語は選んだ単語を覚えて、次から先に出します",
    ),
    ("Forget learned words", "忘记学到的词", "学習した単語を消去"),
    (
        "Deletes the words 中文（拼音） learned; your own words stay",
        "删除中文（拼音） 学到的词；你自己的词保留",
        "中文（拼音） が学習した単語を削除します。自分で追加した単語は残ります",
    ),
    (
        "Deletes the words 中文（五笔） learned; your own words stay",
        "删除中文（五笔） 学到的词；你自己的词保留",
        "中文（五笔） が学習した単語を削除します。自分で追加した単語は残ります",
    ),
    ("Forget…", "忘记…", "消去…"),
    (
        "Deletes the words 日本語 learned; your own words stay",
        "清空日语已学词库，自定义词条会保留",
        "日本語が学習した単語を削除します。自分で追加した単語は残ります",
    ),
    (
        "Clipboard history comes from the system ({}), not from here.",
        "剪贴板历史由系统提供（{}），这里没有。",
        "クリップボード履歴はシステム（{}）の機能で、ここにはありません。",
    ),
    ("Sync", "同步", "同期"),
    (
        "Sync learned words and dictionaries",
        "同步学到的词和词典",
        "学習した単語と辞書を同期",
    ),
    (
        "中文's learned words and your Japanese and English dictionaries, with your own server",
        "中文学到的词和你的日语、英语词典，通过你自己的服务器",
        "中文の学習した単語と日本語・英語の辞書を、自分のサーバーと",
    ),
    ("Not synced yet", "尚未同步", "まだ同期していません"),
    ("Syncing…", "正在同步…", "同期中…"),
    ("Last synced {}", "上次同步：{}", "前回の同期：{}"),
    (
        "Can't reach the server. Syncs once it can",
        "无法连接服务器，连上后会自动同步",
        "サーバーに接続できません。接続できたら同期します",
    ),
    (
        "Wrong username or password",
        "用户名或密码错误",
        "ユーザー名またはパスワードが違います",
    ),
    ("Server and login", "服务器和登录", "サーバーとログイン"),
    ("Not set", "未设置", "未設定"),
    (
        "Delete learned words and dictionaries on the server",
        "删除服务器上学到的词和词典",
        "サーバー上の学習した単語と辞書を削除",
    ),
    (
        "The learned words and dictionaries on your devices stay",
        "你设备上学到的词和词典会保留",
        "各端末の学習した単語と辞書は残ります",
    ),
    ("Server address", "服务器地址", "サーバーのアドレス"),
    (
        "An https:// address",
        "需要 https:// 地址",
        "https:// のアドレスを入力してください",
    ),
    ("Username", "用户名", "ユーザー名"),
    ("Password", "密码", "パスワード"),
    ("Save", "保存", "保存"),
    (
        "Deletes the learned words and dictionaries of all your devices from the server and turns sync off. The learned words and dictionaries on this PC and your other devices stay. Turning sync on again uploads this PC's learned words and dictionaries.",
        "将从服务器删除你所有设备学到的词和词典，并关闭同步。这台电脑和其他设备上学到的词和词典会保留。再次打开同步时会上传这台电脑学到的词和词典。",
        "すべての端末の学習した単語と辞書をサーバーから削除し、同期をオフにします。この PC と他の端末の学習した単語と辞書は残ります。同期をもう一度オンにすると、この PC の学習した単語と辞書をアップロードします。",
    ),
    (
        "Learned words and dictionaries deleted on the server",
        "已在服务器上删除学到的词和词典",
        "サーバー上の学習した単語と辞書を削除しました",
    ),
    (
        "Can't reach the server. Nothing was deleted",
        "无法连接服务器，没有删除任何内容",
        "サーバーに接続できません。何も削除されていません",
    ),
    ("Delete…", "删除…", "削除…"),
    ("Backup", "备份", "バックアップ"),
    ("Export settings", "导出设置", "設定をエクスポート"),
    (
        "Every setting and your own words, in one file",
        "所有设置和你自己的词，保存为一个文件",
        "すべての設定と自分の単語を 1 つのファイルに",
    ),
    ("Export…", "导出…", "エクスポート…"),
    ("Import settings", "导入设置", "設定をインポート"),
    (
        "Restore from an exported file",
        "从导出的文件恢复",
        "エクスポートしたファイルから復元",
    ),
    ("Import…", "导入…", "インポート…"),
    ("Version {} · {}", "版本 {} · {}", "バージョン {} · {}"),
    ("Help and feedback", "帮助与反馈", "ヘルプとフィードバック"),
    (
        "SebType's issues on GitHub",
        "SebType 在 GitHub 上的问题页",
        "GitHub の SebType の Issues ページ",
    ),
    (
        "Licence and credits",
        "许可与致谢",
        "ライセンスとクレジット",
    ),
    ("Updates", "更新", "アップデート"),
    ("Not checked yet", "尚未检查", "まだ確認していません"),
    ("Checking…", "正在检查…", "確認しています…"),
    (
        "SebType is up to date",
        "SebType 已是最新版本",
        "SebType は最新です",
    ),
    (
        "SebType {} is available",
        "SebType {} 可以更新了",
        "SebType {} にアップデートできます",
    ),
    (
        "Can't reach GitHub",
        "无法连接 GitHub",
        "GitHub に接続できません",
    ),
    (
        "Downloading SebType {}…",
        "正在下载 SebType {}…",
        "SebType {} をダウンロードしています…",
    ),
    (
        "Installing SebType {}…",
        "正在安装 SebType {}…",
        "SebType {} をインストールしています…",
    ),
    (
        "Waiting for administrator approval — check the taskbar",
        "等待管理员授权 — 请查看任务栏",
        "管理者の承認を待っています — タスクバーを確認してください",
    ),
    (
        "SebType {} is installed. Reopen this window",
        "SebType {} 已安装，请重新打开本窗口",
        "SebType {} を導入済み。画面を開き直してください",
    ),
    (
        "The update didn't install",
        "更新未能安装",
        "アップデートをインストールできませんでした",
    ),
    ("Last checked {}", "上次检查：{}", "前回の確認：{}"),
    (
        "You have {}. Installing it needs an administrator's approval",
        "当前版本 {}。安装需要管理员授权",
        "現在は {}。インストールには管理者の承認が必要",
    ),
    (
        "Log out and in, or turn Virtual Keyboard off and on, to use it",
        "重新登录或关闭再打开虚拟键盘后生效",
        "再ログインか仮想キーボードのオフ・オンで有効",
    ),
    ("Update…", "更新…", "アップデート…"),
    ("Try again", "重试", "もう一度"),
    ("Check now", "立即检查", "今すぐ確認"),
    ("What's new", "更新内容", "新機能・変更点"),
    (
        "Loading older releases…",
        "正在加载更早的版本…",
        "過去のリリースを読み込んでいます…",
    ),
    ("Load more", "加载更多", "もっと読み込む"),
    (
        "Check for updates automatically",
        "自动检查更新",
        "アップデートを自動で確認",
    ),
    (
        "Once a day, from SebType's releases on GitHub",
        "每天一次，查看 GitHub 上 SebType 的新版本",
        "1 日 1 回、GitHub の SebType のリリースを確認します",
    ),
    ("SebType Setup", "SebType 安装向导", "SebType セットアップ"),
    ("Step {} of {}", "第 {} 步，共 {} 步", "ステップ {} / {}"),
    ("Install SebType", "安装 SebType", "SebType をインストール"),
    (
        "Chinese, Japanese, and English input in one place.",
        "支持中文、日语和英文输入。",
        "中国語・日本語・英語をまとめて入力できます。",
    ),
    (
        "Installs Chinese (Pinyin and Wubi 86), Japanese, and SebType Configurator.",
        "包含中文（拼音、五笔 86）、日语、英文输入，以及 SebType 设置。",
        "中国語（ピンイン・五筆86）、日本語、英語と、SebType 設定をインストールします。",
    ),
    ("Install", "安装", "インストール"),
    ("Update SebType", "更新 SebType", "SebType をアップデート"),
    (
        "Updates SebType to the latest version.",
        "将 SebType 更新到最新版本。",
        "SebType を最新バージョンに更新します。",
    ),
    (
        "Your settings and learned words stay right where they are.",
        "原有设置和已学词库都会保留。",
        "設定や学習した単語はそのまま引き継がれます。",
    ),
    ("Update", "更新", "アップデート"),
    (
        "Installing SebType",
        "正在安装 SebType",
        "SebType をインストール中",
    ),
    (
        "Installing packages…",
        "正在安装软件包…",
        "パッケージをインストールしています…",
    ),
    (
        "Finishing setup…",
        "正在完成配置…",
        "初期設定を行っています…",
    ),
    (
        "Couldn't finish installing",
        "安装未能完成",
        "インストールに失敗しました",
    ),
    (
        "Approve the administrator prompt when it appears.",
        "需要管理员权限，请在弹窗中允许。",
        "管理者パスワードの確認が出たら許可してください。",
    ),
    (
        "Setting up your input methods and SebType Configurator…",
        "正在配置输入法和 SebType 设置…",
        "入力環境と SebType 設定を準備しています…",
    ),
    (
        "Updating SebType",
        "正在更新 SebType",
        "SebType をアップデート中",
    ),
    (
        "Updating packages…",
        "正在更新软件包…",
        "パッケージを更新しています…",
    ),
    (
        "Updating your setup…",
        "正在更新配置…",
        "設定を更新しています…",
    ),
    (
        "Couldn't finish updating",
        "更新未能完成",
        "アップデートに失敗しました",
    ),
    (
        "Approve the administrator prompt when it appears. Your settings and learned words won't be touched.",
        "需要管理员权限，请在弹窗中允许。原有设置和词库都会保留。",
        "管理者パスワードの確認が出たら許可してください。設定や学習した単語はそのまま残ります。",
    ),
    (
        "Updating input methods and SebType Configurator…",
        "正在更新输入法和 SebType 设置…",
        "入力環境と SebType 設定を更新しています…",
    ),
    ("Retry", "重试", "やり直す"),
    ("Account sync", "账号同步", "アカウント同期"),
    (
        "Use your own sync server to keep learned words and custom dictionaries in sync across devices. You can also set this up later.",
        "连接你的同步服务器，在多台设备间同步词库和常用词。也可以先跳过，以后在 SebType 设置里再配。",
        "自分の同期サーバーをつなぐと、学習した単語や辞書をほかの端末と同期できます。あとから SebType 設定で設定することもできます。",
    ),
    ("Skip", "跳过", "スキップ"),
    ("Sign in & continue", "登录并继续", "サインインして続行"),
    (
        "SebType is ready!",
        "SebType 已准备就绪！",
        "SebType の準備ができました！",
    ),
    (
        "Switch EN → 中 → あ",
        "切换 EN → 中 → あ",
        "EN → 中 → あ を切り替え",
    ),
    (
        "Tap Shift in Chinese or Japanese for quick English",
        "中文或日语输入时轻按 Shift 临时打英文",
        "中国語・日本語の入力中に短く押すと英字入力",
    ),
    ("Switch 简 ↔ 繁", "切换简 ↔ 繁", "簡体字 ↔ 繁体字を切り替え"),
    (
        "Switch あ ↔ ア",
        "切换 あ ↔ ア",
        "ひらがな ↔ カタカナを切り替え",
    ),
    ("Almost ready", "即将就绪", "あと少しです"),
    (
        "A few quick steps left so SebType works everywhere:",
        "还有几步，完成后就能在所有应用里使用 SebType：",
        "すべてのアプリで使うには、あと次の手順が必要です：",
    ),
    (
        "SebType is active in all apps",
        "SebType 已在所有应用中生效",
        "すべてのアプリで SebType が有効です",
    ),
    (
        "SebType isn't active in all apps yet",
        "SebType 尚未在所有应用中生效",
        "まだすべてのアプリで有効になっていません",
    ),
    (
        "Apps have SebType's environment settings",
        "应用环境已就绪",
        "アプリに環境設定が反映されています",
    ),
    (
        "Log out and back in once so Steam, WINE, and other X11 apps pick up SebType",
        "重新登录一次，Steam、WINE 等应用就能使用 SebType",
        "一度ログアウトしてログインし直すと、Steam や WINE などでも使えます",
    ),
    ("Turned off: {}", "已停用：{}", "オフにしました：{}"),
    (
        "\"{0}\" in {1} (line {2}) conflicts with SebType",
        "{1}（第 {2} 行）的“{0}”与 SebType 冲突",
        "{1}（{2} 行目）の「{0}」が競合しています",
    ),
    (
        "SebType is added to Windows input methods",
        "SebType 已添加到 Windows 输入法",
        "Windows の入力方式に登録されています",
    ),
    (
        "SebType is missing from Windows' Chinese or Japanese input methods",
        "Windows 的中文或日语输入法中缺少 SebType",
        "Windows の中国語・日本語の入力方式に SebType が入っていません",
    ),
    ("Turn on", "开启", "オンにする"),
    ("Log out", "注销", "ログアウト"),
    ("Turn off", "停用", "オフにする"),
    ("Open file", "打开文件", "ファイルを開く"),
    (
        "Open SebType Configurator",
        "打开 SebType 设置",
        "SebType 設定を開く",
    ),
    ("Finish", "完成", "完了"),
    ("Minimize", "最小化", "最小化"),
    ("Maximize", "最大化", "最大化"),
    ("Restore", "还原", "元のサイズに戻す"),
    ("Close", "关闭", "閉じる"),
    (
        "Checking the server and login…",
        "正在检查服务器和账号…",
        "サーバーとログインを確認中…",
    ),
    ("Connected and ready to sync", "连接成功", "接続できました"),
    (
        "Can't reach the server. Check the address and your network",
        "无法连接服务器，请检查地址和网络",
        "サーバーに接続できません。アドレスとネットワークを確認してください",
    ),
    (
        "That address isn't a SebType sync server",
        "这个地址不是 SebType 同步服务器",
        "このアドレスは SebType の同期サーバーではありません",
    ),
    (
        "The server's HTTPS certificate isn't trusted",
        "服务器的 HTTPS 证书不受信任",
        "サーバーの HTTPS 証明書が信頼されていません",
    ),
    ("Connection", "连接", "接続"),
    ("Refresh status", "刷新状态", "状態を更新"),
    ("Save anyway", "仍然保存", "このまま保存"),
    (
        "Save anyway & continue",
        "仍然保存并继续",
        "このまま保存して続行",
    ),
    ("Common settings", "常用设置", "よく使う設定"),
    (
        "You can change any of these later in SebType Configurator.",
        "之后随时可以在 SebType 设置里调整。",
        "あとから SebType 設定でいつでも変更できます。",
    ),
    ("Next", "下一步", "次へ"),
    (
        "Conflicting Fcitx5 autostart removed",
        "已移除冲突的 Fcitx5 自启动",
        "競合する Fcitx5 の自動起動を削除しました",
    ),
    (
        "Leftover fcitx5-autostart conflicts with SebType; remove it with: sudo dnf remove fcitx5-autostart",
        "残留的 fcitx5-autostart 与 SebType 冲突；请运行卸载：sudo dnf remove fcitx5-autostart",
        "残っている fcitx5-autostart が SebType と競合します。次のコマンドで削除してください: sudo dnf remove fcitx5-autostart",
    ),
    ("Remove", "移除", "削除"),
    ("Show password", "显示密码", "パスワードを表示"),
    ("Hide password", "隐藏密码", "パスワードを隠す"),
];

/// Looks up a translation from [`CATALOG`] by exact English key (used for desktop notifications
/// and external strings outside Rune views).
pub fn tr_by_en(locale: Locale, en: &str) -> String {
    if locale == Locale::En {
        return en.to_string();
    }
    for &(e, zh, ja) in CATALOG {
        if e == en {
            return match locale {
                Locale::En => e,
                Locale::ZhHans | Locale::ZhHant => zh,
                Locale::Ja => ja,
            }
            .to_string();
        }
    }
    en.to_string()
}

/// Locale-bound string accessor for SebType UI views.
#[derive(Clone, Copy, Debug)]
pub struct Strs {
    pub locale: Locale,
}

impl Strs {
    #[inline]
    pub const fn new(locale: Locale) -> Self {
        Self { locale }
    }

    #[inline]
    pub const fn tr(&self, en: &'static str, zh: &'static str, ja: &'static str) -> &'static str {
        match self.locale {
            Locale::En => en,
            Locale::ZhHans | Locale::ZhHant => zh,
            Locale::Ja => ja,
        }
    }

    pub fn fmt1(&self, en: &'static str, zh: &'static str, ja: &'static str, a: &str) -> String {
        self.tr(en, zh, ja).replacen("{}", a, 1)
    }

    pub fn fmt2(
        &self,
        en: &'static str,
        zh: &'static str,
        ja: &'static str,
        a: &str,
        b: &str,
    ) -> String {
        self.tr(en, zh, ja)
            .replacen("{}", a, 1)
            .replacen("{}", b, 1)
    }

    pub fn ja_pos_labels(&self) -> [&'static str; 6] {
        [
            self.tr("Noun", "名词", "名詞"),
            self.tr("Proper noun", "专有名词", "固有名詞"),
            self.tr("Person", "人名", "人名"),
            self.tr("Place", "地名", "地名"),
            self.tr("Organization", "组织", "組織"),
            self.tr("Emoticon", "颜文字", "顔文字"),
        ]
    }

    pub fn backup_file(&self) -> String {
        format!(
            "{}.json",
            self.tr("SebType settings", "SebType 设置", "SebType 設定")
        )
    }

    pub fn lang_name(id: &str) -> &'static str {
        match id {
            "zh" => "中文（拼音）",
            "wb" => "中文（五笔）",
            "ja" => "日本語",
            _ => "English",
        }
    }

    pub fn lang_detail(&self, id: &str) -> &'static str {
        match id {
            "zh" => self.tr("Pinyin", "拼音", "ピンイン"),
            "wb" => self.tr(
                "Wubi 86 · Pinyin fallback",
                "五笔86 · 拼音混输",
                "五筆86 · ピンイン混在",
            ),
            "ja" => self.tr("Romaji", "罗马字", "ローマ字入力"),
            _ => self.tr("The US keyboard", "美式键盘", "US キーボード"),
        }
    }

    pub fn sync_check_text(&self, c: SyncCheck) -> &'static str {
        match c {
            SyncCheck::None => "",
            SyncCheck::Checking => self.tr(
                "Checking the server and login…",
                "正在检查服务器和账号…",
                "サーバーとログインを確認中…",
            ),
            SyncCheck::Connected => {
                self.tr("Connected and ready to sync", "连接成功", "接続できました")
            }
            SyncCheck::LoginFailed => self.tr(
                "Wrong username or password",
                "用户名或密码错误",
                "ユーザー名またはパスワードが違います",
            ),
            SyncCheck::Unreachable => self.tr(
                "Can't reach the server. Check the address and your network",
                "无法连接服务器，请检查地址和网络",
                "サーバーに接続できません。アドレスとネットワークを確認してください",
            ),
            SyncCheck::NotSebType => self.tr(
                "That address isn't a SebType sync server",
                "这个地址不是 SebType 同步服务器",
                "このアドレスは SebType の同期サーバーではありません",
            ),
            SyncCheck::Tls => self.tr(
                "The server's HTTPS certificate isn't trusted",
                "服务器的 HTTPS 证书不受信任",
                "サーバーの HTTPS 証明書が信頼されていません",
            ),
        }
    }

    pub fn toast_message(&self, m: Msg, arg: &str) -> String {
        match m {
            Msg::None => String::new(),
            Msg::Applied => self.tr("Applied", "已应用", "適用しました").into(),
            Msg::ZhRedeployed => self
                .tr(
                    "Applied · 中文 redeployed",
                    "已应用 · 中文已重新部署",
                    "適用しました · 中文を再デプロイしました",
                )
                .into(),
            Msg::JaNextTime => self
                .tr(
                    "Applied · 日本語 takes it from the next time you type",
                    "已应用，日语下次输入时生效",
                    "適用しました · 日本語は次の入力から反映されます",
                )
                .into(),
            Msg::ThemeNextTime => self
                .tr(
                    "Applied · from the next time the candidate window opens",
                    "已应用 · 下次打开候选窗时生效",
                    "適用しました · 次に候補ウィンドウを開いたときから反映されます",
                )
                .into(),
            Msg::SavedZh => self
                .tr(
                    "Saved · 中文 redeployed",
                    "已保存 · 中文已重新部署",
                    "保存しました · 中文を再デプロイしました",
                )
                .into(),
            Msg::WordGone => self
                .tr(
                    "That word was removed meanwhile; your change is in Add",
                    "这个词语刚被删除；你的修改已放在“添加”里",
                    "その単語は削除されていました。変更内容は「追加」欄にあります",
                )
                .into(),
            Msg::WordsChanged => self
                .tr(
                    "My words changed; try again",
                    "我的词语已有变动，请再试一次",
                    "自分の単語が変わりました。もう一度お試しください",
                )
                .into(),
            Msg::SavedJa => self
                .tr(
                    "Saved · 日本語 takes it from the next time you type",
                    "已保存，日语下次输入时生效",
                    "保存しました · 日本語は次の入力から反映されます",
                )
                .into(),
            Msg::DeletedZh => self
                .tr(
                    "Deleted · 中文 redeployed",
                    "已删除 · 中文已重新部署",
                    "削除しました · 中文を再デプロイしました",
                )
                .into(),
            Msg::Deleted => self.tr("Deleted", "已删除", "削除しました").into(),
            Msg::NothingLearned => self
                .tr(
                    "No learned words",
                    "没有已学的词",
                    "学習した単語はありません",
                )
                .into(),
            Msg::Forgotten => self
                .tr(
                    "Learned words forgotten",
                    "已忘记学到的词",
                    "学習した単語を消去しました",
                )
                .into(),
            Msg::Exported => self.fmt1(
                "Exported to {}",
                "已导出到 {}",
                "{} にエクスポートしました",
                arg,
            ),
            Msg::Imported => self.tr("Imported", "已导入", "インポートしました").into(),
            Msg::NotABackup => self
                .tr(
                    "This file wasn't exported by SebType Configurator",
                    "这不是 SebType 设置导出的文件",
                    "これは SebType 設定でエクスポートしたファイルではありません",
                )
                .into(),
            Msg::PinyinLettersOnly => self
                .tr(
                    "Pinyin letters only",
                    "拼音只能包含字母",
                    "ピンインは英字だけです",
                )
                .into(),
            Msg::ReadingHiraganaOnly => self
                .tr(
                    "The reading must be hiragana",
                    "读音只能用平假名",
                    "読みはひらがなだけです",
                )
                .into(),
            Msg::Failed => self.fmt1(
                "Not applied: {}",
                "没有应用：{}",
                "適用できませんでした：{}",
                arg,
            ),
            Msg::SyncDeleted => self
                .tr(
                    "Learned words and dictionaries deleted on the server",
                    "已在服务器上删除学到的词和词典",
                    "サーバー上の学習した単語と辞書を削除しました",
                )
                .into(),
            Msg::SyncDeleteFailed => self
                .tr(
                    "Can't reach the server. Nothing was deleted",
                    "无法连接服务器，没有删除任何内容",
                    "サーバーに接続できません。何も削除されていません",
                )
                .into(),
        }
    }

    pub fn ready_check_text(&self, check: &ReadyCheck) -> String {
        match check.kind {
            ReadyCheckKind::LinuxImRunning => {
                if check.ok {
                    self.tr(
                        "SebType is active in all apps",
                        "SebType 已在所有应用中生效",
                        "すべてのアプリで SebType が有効です",
                    )
                    .into()
                } else {
                    self.tr(
                        "SebType isn't active in all apps yet",
                        "SebType 尚未在所有应用中生效",
                        "まだすべてのアプリで有効になっていません",
                    )
                    .into()
                }
            }
            ReadyCheckKind::SessionEnvLogin => {
                if check.ok {
                    self.tr(
                        "Apps have SebType's environment settings",
                        "应用环境已就绪",
                        "アプリに環境設定が反映されています",
                    )
                    .into()
                } else {
                    self.tr(
                        "Log out and back in once so Steam, WINE, and other X11 apps pick up SebType",
                        "重新登录一次，Steam、WINE 等应用就能使用 SebType",
                        "一度ログアウトしてログインし直すと、Steam や WINE などでも使えます",
                    )
                    .into()
                }
            }
            ReadyCheckKind::ConflictingImModule => {
                if check.ok {
                    self.fmt1(
                        "Turned off: {}",
                        "已停用：{}",
                        "オフにしました：{}",
                        &check.text,
                    )
                } else {
                    let tpl = self.tr(
                        "\"{0}\" in {1} (line {2}) conflicts with SebType",
                        "{1}（第 {2} 行）的“{0}”与 SebType 冲突",
                        "{1}（{2} 行目）の「{0}」が競合しています",
                    );
                    tpl.replace("{0}", &check.text)
                        .replace("{1}", &check.file)
                        .replace("{2}", &check.line.to_string())
                }
            }
            ReadyCheckKind::LeftoverFcitx5Autostart => {
                if check.ok {
                    self.tr(
                        "Conflicting Fcitx5 autostart removed",
                        "已移除冲突的 Fcitx5 自启动",
                        "競合する Fcitx5 の自動起動を削除しました",
                    )
                    .into()
                } else {
                    self.tr(
                        "Leftover fcitx5-autostart conflicts with SebType; remove it with: sudo dnf remove fcitx5-autostart",
                        "残留的 fcitx5-autostart 与 SebType 冲突；请运行卸载：sudo dnf remove fcitx5-autostart",
                        "残っている fcitx5-autostart が SebType と競合します。次のコマンドで削除してください: sudo dnf remove fcitx5-autostart",
                    )
                    .into()
                }
            }
            ReadyCheckKind::WindowsTipMissing => {
                if check.ok {
                    self.tr(
                        "SebType is added to Windows input methods",
                        "SebType 已添加到 Windows 输入法",
                        "Windows の入力方式に登録されています",
                    )
                    .into()
                } else {
                    self.tr(
                        "SebType is missing from Windows' Chinese or Japanese input methods",
                        "Windows 的中文或日语输入法中缺少 SebType",
                        "Windows の中国語・日本語の入力方式に SebType が入っていません",
                    )
                    .into()
                }
            }
        }
    }

    pub fn ready_fix_label(&self, check: &ReadyCheck, busy: bool) -> &'static str {
        if busy {
            return "…";
        }
        match check.kind {
            ReadyCheckKind::LinuxImRunning => self.tr("Turn on", "开启", "オンにする"),
            ReadyCheckKind::SessionEnvLogin => self.tr("Log out", "注销", "ログアウト"),
            ReadyCheckKind::ConflictingImModule => {
                if check.own {
                    self.tr("Turn off", "停用", "オフにする")
                } else {
                    self.tr("Open file", "打开文件", "ファイルを開く")
                }
            }
            ReadyCheckKind::LeftoverFcitx5Autostart => self.tr("Remove", "移除", "削除"),
            ReadyCheckKind::WindowsTipMissing => self.tr("Add", "添加", "追加"),
        }
    }
}
