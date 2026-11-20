//! Registry of the English dictionary shards. Each shard is a file `en_<area>.rs` with a `PAIRS` constant of
//! `("texto en español", "English text")` entries; add new shards here.

mod en_core;
mod en_dialogs;
mod en_edit;
mod en_menu;
mod en_styles;
mod en_tools;
mod en_voice;
mod en_voice_ocr;
mod en_gui_misc;
mod en_core_app;
mod en_lower;

pub(super) const SHARDS: &[&[(&str, &str)]] = &[
    en_core::PAIRS,
    en_dialogs::PAIRS,
    en_edit::PAIRS,
    en_menu::PAIRS,
    en_styles::PAIRS,
    en_tools::PAIRS,
    en_voice::PAIRS,
    en_voice_ocr::PAIRS,
    en_gui_misc::PAIRS,
    en_core_app::PAIRS,
    en_lower::PAIRS,
];
