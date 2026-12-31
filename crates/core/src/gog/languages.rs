//! The languages games come in, under the names that GOG, Windows and Steam have for them.

/// One language. The table is fixed: a language that is not in it is not understood.
#[derive(Debug, PartialEq, Eq)]
pub struct Language {
    /// GOG's code, such as `en-US`.
    pub code: &'static str,
    /// Its name in English, for the user.
    pub name: &'static str,
    /// Windows' numbers for it, which installers use.
    numbers: &'static [u32],
    /// Steam's name for it, if Steam can be used in it.
    pub steam: Option<&'static str>,
}

impl Language {
    pub fn numbered(number: u32) -> Option<&'static Self> {
        ALL.iter().find(|language| language.numbers.contains(&number))
    }

    pub fn coded(code: &str) -> Option<&'static Self> {
        ALL.iter().find(|language| language.code.eq_ignore_ascii_case(code))
    }

    /// The one that Steam has this name for.
    pub fn of_steam(name: &str) -> Option<&'static Self> {
        ALL.iter().find(|language| language.steam == Some(name))
    }
}

const fn on_steam(code: &'static str, name: &'static str, numbers: &'static [u32], steam: &'static str) -> Language {
    Language { code, name, numbers, steam: Some(steam) }
}

const fn other(code: &'static str, name: &'static str, numbers: &'static [u32]) -> Language {
    Language { code, name, numbers, steam: None }
}

static ALL: &[Language] = &[
    on_steam("en-US", "English", &[1033], "english"),
    on_steam("en-GB", "English (UK)", &[2057], "english"),
    other("af-ZA", "Afrikaans", &[1078]),
    on_steam("ar", "Arabic", &[1025], "arabic"),
    other("az-AZ", "Azerbaijani", &[1068]),
    other("be-BY", "Belarusian", &[1059]),
    on_steam("bg-BG", "Bulgarian", &[1026], "bulgarian"),
    other("bn-BD", "Bengali", &[2117]),
    other("bs-BA", "Bosnian", &[5146]),
    other("ca-ES", "Catalan", &[1027]),
    on_steam("cs-CZ", "Czech", &[1029], "czech"),
    other("cy-GB", "Welsh", &[1106]),
    on_steam("da-DK", "Danish", &[1030], "danish"),
    on_steam("de-DE", "German", &[1031], "german"),
    other("dv-MV", "Divehi", &[1125]),
    on_steam("el-GR", "Greek", &[1032], "greek"),
    on_steam("es-ES", "Spanish", &[3082, 1034], "spanish"),
    on_steam("es-MX", "Spanish (Latin America)", &[2058], "latam"),
    other("et-EE", "Estonian", &[1061]),
    other("eu-ES", "Basque", &[1069]),
    other("fa-IR", "Persian", &[1065]),
    on_steam("fi-FI", "Finnish", &[1035], "finnish"),
    other("fo-FO", "Faroese", &[1080]),
    on_steam("fr-FR", "French", &[1036], "french"),
    other("gl-ES", "Galician", &[1110]),
    other("gu-IN", "Gujarati", &[1095]),
    other("he-IL", "Hebrew", &[1037]),
    other("hi-IN", "Hindi", &[1081]),
    other("hr-HR", "Croatian", &[1050]),
    on_steam("hu-HU", "Hungarian", &[1038], "hungarian"),
    other("hy-AM", "Armenian", &[1067]),
    on_steam("id-ID", "Indonesian", &[1057], "indonesian"),
    other("is-IS", "Icelandic", &[1039]),
    on_steam("it-IT", "Italian", &[1040], "italian"),
    on_steam("ja-JP", "Japanese", &[1041], "japanese"),
    other("ka-GE", "Georgian", &[1079]),
    other("kk-KZ", "Kazakh", &[1087]),
    other("kn-IN", "Kannada", &[1099]),
    on_steam("ko-KR", "Korean", &[1042], "koreana"),
    other("kok-IN", "Konkani", &[1111]),
    other("ky-KG", "Kyrgyz", &[1088]),
    other("lt-LT", "Lithuanian", &[1063]),
    other("lv-LV", "Latvian", &[1062]),
    other("mi-NZ", "Maori", &[1153]),
    other("mk-MK", "Macedonian", &[1071]),
    other("ml-IN", "Malayalam", &[1100]),
    other("mn-MN", "Mongolian", &[1104]),
    other("mr-IN", "Marathi", &[1102]),
    other("ms-MY", "Malay", &[1086]),
    other("mt-MT", "Maltese", &[1082]),
    on_steam("nb-NO", "Norwegian", &[1044], "norwegian"),
    on_steam("nl-NL", "Dutch", &[1043], "dutch"),
    other("pa-IN", "Punjabi", &[1094]),
    on_steam("pl-PL", "Polish", &[1045], "polish"),
    on_steam("pt-BR", "Portuguese (Brazil)", &[1046], "brazilian"),
    on_steam("pt-PT", "Portuguese", &[2070], "portuguese"),
    on_steam("ro-RO", "Romanian", &[1048], "romanian"),
    on_steam("ru-RU", "Russian", &[1049], "russian"),
    other("sa-IN", "Sanskrit", &[1103]),
    other("sk-SK", "Slovak", &[1051]),
    other("sl-SI", "Slovenian", &[1060]),
    other("sq-AL", "Albanian", &[1052]),
    other("sr-SP", "Serbian", &[2074, 3098]),
    on_steam("sv-SE", "Swedish", &[1053], "swedish"),
    other("sw-KE", "Swahili", &[1089]),
    other("ta-IN", "Tamil", &[1097]),
    other("te-IN", "Telugu", &[1098]),
    on_steam("th-TH", "Thai", &[1054], "thai"),
    other("tl-PH", "Filipino", &[1124]),
    other("tn-ZA", "Tswana", &[1074]),
    on_steam("tr-TR", "Turkish", &[1055], "turkish"),
    other("tt-RU", "Tatar", &[1092]),
    on_steam("uk-UA", "Ukrainian", &[1058], "ukrainian"),
    other("ur-PK", "Urdu", &[1056]),
    other("uz-UZ", "Uzbek", &[1091]),
    on_steam("vi-VN", "Vietnamese", &[1066], "vietnamese"),
    other("xh-ZA", "Xhosa", &[1076]),
    on_steam("zh-Hans", "Chinese (simplified)", &[2052], "schinese"),
    on_steam("zh-Hant", "Chinese (traditional)", &[1028], "tchinese"),
    other("zu-ZA", "Zulu", &[1077]),
];
