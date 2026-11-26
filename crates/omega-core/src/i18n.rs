#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Uk,
    Ru,
    En,
}

impl Lang {
    pub fn from_code(code: &str) -> Self {
        match code.trim().to_lowercase().as_str() {
            "uk" | "ua" => Self::Uk,
            "en" => Self::En,
            _ => Self::Ru,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Uk => "uk",
            Self::Ru => "ru",
            Self::En => "en",
        }
    }
}

/// Helper selecting localized string cleanly without duplication.
#[inline]
pub fn tr(lang: Lang, uk: &'static str, ru: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Uk => uk,
        Lang::Ru => ru,
        Lang::En => en,
    }
}

pub struct UiStrings {
    pub home_tooltip: &'static str,
    pub settings_tooltip: &'static str,
    pub catalog_tooltip: &'static str,
    pub instances_tooltip: &'static str,
    pub servers_tooltip: &'static str,
    pub store_tooltip: &'static str,
    pub console_tooltip: &'static str,
    pub friends_tooltip: &'static str,
    pub accounts_tooltip: &'static str,
    pub sound_on: &'static str,
    pub sound_off: &'static str,
    pub play_btn: &'static str,
    pub stop_btn: &'static str,
    pub launching_btn: &'static str,
    pub change_version_tip: &'static str,
    pub minutes_short: &'static str,
    pub back_btn: &'static str,

    pub store_title: &'static str,
    pub store_subtitle: &'static str,
    pub tab_skins: &'static str,
    pub tab_recent: &'static str,
    pub tab_capes: &'static str,
    pub tab_cosmetics: &'static str,

    pub instances_title: &'static str,
    pub instances_subtitle: &'static str,
    pub create_instance: &'static str,
    pub import_instance: &'static str,
    pub folder_all: &'static str,

    pub modrinth_title: &'static str,
    pub tab_mods: &'static str,
    pub tab_shaders: &'static str,
    pub tab_textures: &'static str,
    pub tab_modpacks: &'static str,
    pub search_btn: &'static str,
    pub queue_btn: &'static str,

    pub accounts_title: &'static str,
    pub accounts_subtitle: &'static str,
    pub login_microsoft: &'static str,
    pub login_ely: &'static str,
    pub add_offline: &'static str,
    pub omega_account_title: &'static str,

    pub servers_title: &'static str,
    pub servers_subtitle: &'static str,
    pub refresh_btn: &'static str,
    pub add_server_btn: &'static str,
    pub connect_btn: &'static str,

    pub friends_title: &'static str,
    pub friends_subtitle: &'static str,
    pub friends_my_code: &'static str,
    pub friends_not_logged_in: &'static str,
    pub friends_tab_friends: &'static str,
    pub friends_tab_requests: &'static str,
    pub friends_tab_chats: &'static str,

    pub console_title: &'static str,
    pub console_subtitle: &'static str,
    pub clear_btn: &'static str,
    pub copy_btn: &'static str,
    pub export_btn: &'static str,
    pub kill_btn: &'static str,

    pub settings_title: &'static str,
    pub settings_subtitle: &'static str,
    pub language_title: &'static str,
    pub ram_title: &'static str,
    pub launch_mode_title: &'static str,
    pub mode_keep_open: &'static str,
    pub mode_hibernate: &'static str,
    pub mode_close: &'static str,
    pub clear_cache_btn: &'static str,
    pub optimize_db_btn: &'static str,
}

pub fn strings(lang: Lang) -> UiStrings {
    UiStrings {
        home_tooltip: tr(lang, "Головна", "Главная", "Home"),
        settings_tooltip: tr(lang, "Налаштування", "Настройки", "Settings"),
        catalog_tooltip: tr(lang, "Каталог", "Каталог", "Catalog"),
        instances_tooltip: tr(lang, "Збірки", "Сборки", "Instances"),
        servers_tooltip: tr(lang, "Сервери", "Серверы", "Servers"),
        store_tooltip: tr(lang, "Магазин Omega", "Магазин Omega", "Omega Store"),
        console_tooltip: tr(lang, "Консоль", "Консоль", "Console"),
        friends_tooltip: tr(lang, "Друзі", "Друзья", "Friends"),
        accounts_tooltip: tr(lang, "Акаунти", "Аккаунты", "Accounts"),
        sound_on: tr(lang, "Увімкнути звук", "Включить звук", "Unmute"),
        sound_off: tr(lang, "Вимкнути звук", "Отключить звук", "Mute"),
        play_btn: tr(lang, "ГРАТИ", "ИГРАТЬ", "PLAY"),
        stop_btn: tr(lang, "СТОП", "СТОП", "STOP"),
        launching_btn: tr(lang, "ЗАПУСК...", "ЗАПУСК...", "LAUNCHING..."),
        change_version_tip: tr(lang, "Змінити версію", "Сменить версию", "Change Version"),
        minutes_short: tr(lang, "хв", "мин", "min"),
        back_btn: tr(lang, "← Назад", "← Назад", "← Back"),

        store_title: tr(lang, "Магазин Omega", "Магазин Omega", "Omega Store"),
        store_subtitle: tr(
            lang,
            "Скіни, нещодавні образи, офіційні плащі Mojang та 3D-косметика",
            "Скины, недавние образы, официальные плащи Mojang и 3D-косметика",
            "Skins, recent wardrobe, official Mojang capes & 3D cosmetics",
        ),
        tab_skins: tr(lang, "Скіни", "Скины", "Skins"),
        tab_recent: tr(lang, "Нещодавні", "Недавние", "Recent"),
        tab_capes: tr(lang, "Плащі", "Плащи", "Capes"),
        tab_cosmetics: tr(lang, "Косметика", "Косметика", "Cosmetics"),

        instances_title: tr(lang, "Версії та збірки Minecraft", "Версии и сборки Minecraft", "Minecraft Versions & Instances"),
        instances_subtitle: tr(
            lang,
            "Керування локальними збірками, версіями та модами",
            "Управление локальными экземплярами, версиями и модами",
            "Manage local instances, versions, and mods",
        ),
        create_instance: tr(lang, "+ Створити", "+ Создать", "+ Create"),
        import_instance: tr(lang, "Імпорт", "Импорт", "Import"),
        folder_all: tr(lang, "Всі версії", "Все версии", "All Versions"),

        modrinth_title: tr(lang, "Каталог Modrinth & CurseForge", "Каталог Modrinth & CurseForge", "Modrinth & CurseForge Catalog"),
        tab_mods: tr(lang, "Моди", "Моды", "Mods"),
        tab_shaders: tr(lang, "Шейдери", "Шейдеры", "Shaders"),
        tab_textures: tr(lang, "Текстури", "Текстуры", "Textures"),
        tab_modpacks: tr(lang, "Збірки", "Сборки", "Modpacks"),
        search_btn: tr(lang, "Знайти", "Найти", "Search"),
        queue_btn: tr(lang, "Черга", "Очередь", "Queue"),

        accounts_title: tr(lang, "Керування акаунтами", "Управление аккаунтами", "Account Management"),
        accounts_subtitle: tr(
            lang,
            "Microsoft, Ely.by, офлайн профілі та мережевий акаунт Omega",
            "Microsoft, Ely.by, оффлайн-профили и сетевой аккаунт Omega",
            "Microsoft, Ely.by, offline profiles & Omega network account",
        ),
        login_microsoft: tr(lang, "Увійти через Microsoft", "Войти через Microsoft", "Login with Microsoft"),
        login_ely: tr(lang, "Увійти в Ely.by", "Войти через Ely.by", "Login with Ely.by"),
        add_offline: tr(lang, "+ Додати нік", "+ Добавить ник", "+ Add Offline"),
        omega_account_title: tr(lang, "Акаунт Omega (Друзі)", "Аккаунт Omega (Друзья)", "Omega Account (Friends)"),

        servers_title: tr(lang, "Сервери Minecraft", "Серверы Minecraft", "Minecraft Servers"),
        servers_subtitle: tr(
            lang,
            "Пряме підключення (Quick Play), живий пінг та сервери збірки",
            "Прямое подключение (Quick Play), живой пинг и серверы сборки",
            "Quick Play direct connect, live ping & instance servers",
        ),
        refresh_btn: tr(lang, "Оновити", "Обновить", "Refresh"),
        add_server_btn: tr(lang, "+ Додати сервер", "+ Добавить сервер", "+ Add Server"),
        connect_btn: tr(lang, "Грати", "Подключиться", "Connect"),

        friends_title: tr(lang, "Друзі Omega", "Друзья Omega", "Omega Friends"),
        friends_subtitle: tr(
            lang,
            "Онлайн-статус, заявки, запрошення на сервер та чат у реальному часі",
            "Онлайн-статус, заявки, приглашения на сервер и чат в реальном времени",
            "Live presence, friend requests, server invites & chat",
        ),
        friends_my_code: tr(lang, "Мій код:", "Мой код:", "My code:"),
        friends_not_logged_in: tr(
            lang,
            "Увійдіть у мережевий акаунт Omega (в Акаунтах), щоб додавати друзів",
            "Войдите в аккаунт Omega (в Аккаунтах), чтобы добавлять друзей и видеть онлайн",
            "Sign in to your Omega account (in Accounts) to see friends online",
        ),
        friends_tab_friends: tr(lang, "Друзі", "Друзья", "Friends"),
        friends_tab_requests: tr(lang, "Заявки", "Заявки", "Requests"),
        friends_tab_chats: tr(lang, "Чати", "Чаты", "Chats"),

        console_title: tr(lang, "Консоль гри", "Консоль логов игры", "Game Console"),
        console_subtitle: tr(
            lang,
            "Потік stdout / stderr запущеного процесу Minecraft",
            "Прямой нативный перехват stdout и stderr процесса Minecraft",
            "Live stdout & stderr stream from the Minecraft process",
        ),
        clear_btn: tr(lang, "Очистити", "Очистить", "Clear"),
        copy_btn: tr(lang, "Копіювати", "Копировать", "Copy"),
        export_btn: tr(lang, "Експорт", "Экспорт", "Export"),
        kill_btn: tr(lang, "Зупинити", "Убить процесс", "Kill Process"),

        settings_title: tr(lang, "Налаштування", "Настройки лаунчера и JVM", "Launcher & JVM Settings"),
        settings_subtitle: tr(
            lang,
            "ОЗП, Java, кастомізація меню, фони, мова та оптимізація",
            "ОЗУ, Java, кастомизация меню, фоны, язык и оптимизация",
            "RAM, Java, menu customization, backgrounds, language & cleanup",
        ),
        language_title: tr(lang, "Мова інтерфейсу:", "Язык интерфейса:", "Interface Language:"),
        ram_title: tr(lang, "Виділення пам'яті (ОЗП):", "Выделение оперативной памяти:", "Memory Allocation (RAM):"),
        launch_mode_title: tr(lang, "При запуску Minecraft:", "При запуске Minecraft:", "On Minecraft Launch:"),
        mode_keep_open: tr(lang, "Залишати відкритим (Консоль)", "Оставлять открытым (Консоль)", "Keep Open (Console)"),
        mode_hibernate: tr(lang, "Ховати в фон (~10 МБ)", "Скрывать в фон (~10 МБ)", "Hide to Background (~10 MB)"),
        mode_close: tr(lang, "Закривати лаунчер", "Закрывать лаунчер", "Close Launcher"),
        clear_cache_btn: tr(lang, "Очистити кеш", "Очистить кэш", "Clear Cache"),
        optimize_db_btn: tr(lang, "Стиснути БД", "Оптимизировать БД", "Optimize DB"),
    }
}
