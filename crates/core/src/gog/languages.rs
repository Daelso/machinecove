//! The languages games come in, under the names that GOG, Windows and Steam have for them.

/// One language. The table is fixed: a language that is not in it is not understood.
#[derive(Debug, PartialEq, Eq)]
pub struct Language {
    /// GOG's code, such as `en-US`.
    pub code: &'static str,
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
}

const fn on_steam(code: &'static str, numbers: &'static [u32], steam: &'static str) -> Language {
    Language { code, numbers, steam: Some(steam) }
}

const fn other(code: &'static str, numbers: &'static [u32]) -> Language {
    Language { code, numbers, steam: None }
}

static ALL: &[Language] = &[
    on_steam("en-US", &[1033], "english"),
    on_steam("en-GB", &[2057], "english"),
    other("af-ZA", &[1078]),
    on_steam("ar", &[1025], "arabic"),
    other("az-AZ", &[1068]),
    other("be-BY", &[1059]),
    on_steam("bg-BG", &[1026], "bulgarian"),
    other("bn-BD", &[2117]),
    other("bs-BA", &[5146]),
    other("ca-ES", &[1027]),
    on_steam("cs-CZ", &[1029], "czech"),
    other("cy-GB", &[1106]),
    on_steam("da-DK", &[1030], "danish"),
    on_steam("de-DE", &[1031], "german"),
    other("dv-MV", &[1125]),
    on_steam("el-GR", &[1032], "greek"),
    on_steam("es-ES", &[3082, 1034], "spanish"),
    on_steam("es-MX", &[2058], "latam"),
    other("et-EE", &[1061]),
    other("eu-ES", &[1069]),
    other("fa-IR", &[1065]),
    on_steam("fi-FI", &[1035], "finnish"),
    other("fo-FO", &[1080]),
    on_steam("fr-FR", &[1036], "french"),
    other("gl-ES", &[1110]),
    other("gu-IN", &[1095]),
    other("he-IL", &[1037]),
    other("hi-IN", &[1081]),
    other("hr-HR", &[1050]),
    on_steam("hu-HU", &[1038], "hungarian"),
    other("hy-AM", &[1067]),
    on_steam("id-ID", &[1057], "indonesian"),
    other("is-IS", &[1039]),
    on_steam("it-IT", &[1040], "italian"),
    on_steam("ja-JP", &[1041], "japanese"),
    other("ka-GE", &[1079]),
    other("kk-KZ", &[1087]),
    other("kn-IN", &[1099]),
    on_steam("ko-KR", &[1042], "koreana"),
    other("kok-IN", &[1111]),
    other("ky-KG", &[1088]),
    other("lt-LT", &[1063]),
    other("lv-LV", &[1062]),
    other("mi-NZ", &[1153]),
    other("mk-MK", &[1071]),
    other("ml-IN", &[1100]),
    other("mn-MN", &[1104]),
    other("mr-IN", &[1102]),
    other("ms-MY", &[1086]),
    other("mt-MT", &[1082]),
    on_steam("nb-NO", &[1044], "norwegian"),
    on_steam("nl-NL", &[1043], "dutch"),
    other("pa-IN", &[1094]),
    on_steam("pl-PL", &[1045], "polish"),
    on_steam("pt-BR", &[1046], "brazilian"),
    on_steam("pt-PT", &[2070], "portuguese"),
    on_steam("ro-RO", &[1048], "romanian"),
    on_steam("ru-RU", &[1049], "russian"),
    other("sa-IN", &[1103]),
    other("sk-SK", &[1051]),
    other("sl-SI", &[1060]),
    other("sq-AL", &[1052]),
    other("sr-SP", &[2074, 3098]),
    on_steam("sv-SE", &[1053], "swedish"),
    other("sw-KE", &[1089]),
    other("ta-IN", &[1097]),
    other("te-IN", &[1098]),
    on_steam("th-TH", &[1054], "thai"),
    other("tl-PH", &[1124]),
    other("tn-ZA", &[1074]),
    on_steam("tr-TR", &[1055], "turkish"),
    other("tt-RU", &[1092]),
    on_steam("uk-UA", &[1058], "ukrainian"),
    other("ur-PK", &[1056]),
    other("uz-UZ", &[1091]),
    on_steam("vi-VN", &[1066], "vietnamese"),
    other("xh-ZA", &[1076]),
    on_steam("zh-Hans", &[2052], "schinese"),
    on_steam("zh-Hant", &[1028], "tchinese"),
    other("zu-ZA", &[1077]),
];
