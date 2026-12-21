//! Reading indicators shared with stand-alone subtitle quality checks.
pub use snapcue_qc::reading::*;
#[cfg(test)]
use snapcue_contracts::Time;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indicators_can_be_turned_off_and_use_the_configured_limits() {
        let long = "x".repeat(50);
        let defaults = Checks::default();
        let issues = check_with(&long, Time(0), Time(10_000_000), None, false, &defaults);
        assert!(issues.contains(&Issue::LongLine));
        // Highest limit: no warning.
        let relaxed = Checks { max_chars: 60, ..Checks::default() };
        assert!(check_with(&long, Time(0), Time(10_000_000), None, false, &relaxed).is_empty());
        // A disabled indicator does not warn; the others do.
        let no_long = Checks { long_line: false, ..Checks::default() };
        let issues = check_with(&long, Time(0), Time(100_000), None, false, &no_long);
        assert!(!issues.contains(&Issue::LongLine) && issues.contains(&Issue::ShortDuration));
        // Master switch: nothing is evaluated and CPS is not shown.
        let off = Checks { enabled: false, ..Checks::default() };
        assert!(check_with(&long, Time(0), Time(100_000), None, false, &off).is_empty());
        assert!(!off.shows_cps() && off.cps_level(99.0) == Severity::Ok);
        // The warning text reflects the limit.
        assert!(Issue::LongLine.label_with(&relaxed).contains("60"));
    }

    #[test]
    fn visible_text_strips_tags_and_expands_breaks() {
        assert_eq!(visible_text("{\\i1}Hola{\\i0} mundo"), "Hola mundo");
        assert_eq!(visible_text("uno\\Ndos"), "uno\ndos");
        assert_eq!(visible_text("a\\hb"), "a b");
        assert_eq!(visible_text("{\\pos(1,2)}{\\b1}"), "");
        assert_eq!(visible_text("sin cierre {\\i1 abc"), "sin cierre {\\i1 abc");
        assert_eq!(one_line("uno\\Ndos"), "uno ⏎ dos");
    }

    #[test]
    fn the_filter_ignores_accents_case_tags_and_word_order() {
        assert_eq!(fold("¿QUÉ hizo el Ñandú? Straße — “hola”"), "¿que hizo el nandu? strasse - \"hola\"");
        // Combining accents (text typed or pasted in decomposed form) are dropped too.
        assert_eq!(fold("Que\u{301}"), "que");
        assert!(matches_all_words("que", &["¿Qué?"]));
        assert!(matches_all_words("QUÉ", &["que dices"]));
        assert!(matches_all_words("nandu", &["El Ñandú corre"]));
        assert!(matches_all_words("corre nandu", &["El Ñandú corre"]));
        // Override tags and line breaks are not part of what is read.
        assert!(matches_all_words("hola mundo", &["{\\i1}Hola{\\i0}\\Nmundo"]));
        assert!(!matches_all_words("i1", &["{\\i1}Hola"]));
        // A word may be in the text and another in the actor or style.
        assert!(matches_all_words("naruto hola", &["Hola", "Naruto", "Default"]));
        assert!(!matches_all_words("zzz", &["Hola"]));
        assert!(matches_all_words("  ", &["cualquiera"]));
    }

    #[test]
    fn a_backslash_word_searches_raw_tags_and_plain_words_stay_visible() {
        let tagged = "{\\pos(320,40)\\an8\\fad(100,100)\\move(0,0,1,1)\\c&H00FF00&\\t(\\fs20)}hola";
        assert!(matches_all_words("\\pos", &[tagged]));
        assert!(matches_all_words("\\an8", &[tagged]));
        assert!(matches_all_words("\\fad", &[tagged]));
        assert!(matches_all_words("\\move", &[tagged]));
        assert!(matches_all_words("\\c&h", &[tagged]));
        assert!(matches_all_words("\\t(", &[tagged]));
        assert!(matches_all_words("hola", &["{\\b1}hola"]));
        assert!(matches_all_words("hola \\pos", &[tagged]));
        assert!(!matches_all_words("\\pos", &["hola"]));
        assert!(!matches_all_words("pos", &[tagged]), "sin barra no se busca dentro de la etiqueta");
        assert!(!matches_all_words("adios \\pos", &[tagged]));
        assert!(matches_all_words("\\POS", &["{\\pos(1,2)}Hola"]));
    }

    #[test]
    fn counts_ignore_whitespace_and_tags() {
        assert_eq!(counted_chars("{\\i1}ab c{\\i0}\\Nd"), 4);
        assert_eq!(visible_lines("uno\\Ndos"), 2);
        assert_eq!(visible_lines("{\\an8}"), 0);
        assert_eq!(longest_line("abc\\Nabcdef"), 6);
    }

    #[test]
    fn cps_uses_the_duration_and_rejects_non_positive() {
        let value = cps("abcdefghij", Time(0), Time(1_000_000)).unwrap();
        assert!((value - 10.0).abs() < 1e-9);
        assert_eq!(cps("hola", Time(5), Time(5)), None);
        assert_eq!(cps("hola", Time(9), Time(5)), None);
    }

    #[test]
    fn check_flags_each_problem() {
        let ok = check("Hola", Time(0), Time(2_000_000), None, false);
        assert!(ok.is_empty());
        // Several short lines so as not to trigger the long-line warning.
        let block = |lines: usize, width: usize| vec!["a".repeat(width); lines].join("\\N");
        let fast = check(&block(4, 14), Time(0), Time(2_000_000), None, false);
        assert_eq!(fast, vec![Issue::FastReading(Severity::Bad)]);
        let warn = check(&block(3, 12), Time(0), Time(2_000_000), None, false);
        assert_eq!(warn, vec![Issue::FastReading(Severity::Warn)]);
        let short = check("a", Time(0), Time(300_000), None, false);
        assert_eq!(short, vec![Issue::ShortDuration]);
        let backwards = check("a", Time(10), Time(5), None, false);
        assert_eq!(backwards, vec![Issue::NonPositiveDuration]);
        let overlap = check("a", Time(0), Time(2_000_000), Some(Time(1_000_000)), false);
        assert_eq!(overlap, vec![Issue::OverlapsNext]);
        let long = check(
            &format!("{} {}", "a".repeat(30), "b".repeat(20)),
            Time(0),
            Time(9_000_000),
            None,
            false,
        );
        assert_eq!(long, vec![Issue::LongLine]);
    }

    #[test]
    fn comments_are_never_flagged_and_worst_is_the_maximum() {
        assert!(check(&"a".repeat(99), Time(0), Time(1), None, true).is_empty());
        assert_eq!(worst(&[]), Severity::Ok);
        assert_eq!(
            worst(&[Issue::ShortDuration, Issue::OverlapsNext]),
            Severity::Bad
        );
        assert_eq!(worst(&[Issue::LongLine]), Severity::Warn);
    }
}
