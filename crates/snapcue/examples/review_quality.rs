//! Local labeled checks for review rules, reversible ASS markup and memory.
//! This small deterministic control is not an estimate of production precision.
use snapcue::{
    core::review::{Pair, Profile, inspect, suggestions},
    subtext::Checks,
};
use snapcue_contracts::{SubtitleLine, Time};

fn main() {
    let samples = [
        ("See you tomorrow.", false),
        (r"{\i1}Hello!{\i0}", false),
        (r"Two lines\Nare fine.", false),
        (r"{\k40}Hello.", false),
        (r"{\pos(440,50)\t(0,300,\fs60)}Title", false),
        (r"{\p1}m 0 0 l 120 60 60 120{\p0}", false),
        ("Wait  here.", true),
        (r"First\NSecond\NThird", true),
        (r"{\i1}{\i0}", true),
        (" ", true),
        (
            "Here is a line that will definitely need more than a single short row to display.",
            true,
        ),
        ("Okay.", false),
    ];
    let lines: Vec<_> = samples
        .iter()
        .enumerate()
        .map(|(i, (text, _))| SubtitleLine {
            id: i as u64 + 1,
            start: Time::from_ms(i as i64 * 5000),
            end: Time::from_ms(i as i64 * 5000 + 4000),
            text: (*text).into(),
            ..Default::default()
        })
        .collect();
    let issues = inspect(&lines, &Checks::default(), None);
    let mut false_positive = 0;
    let mut missed = 0;
    for (i, (_, expected)) in samples.iter().enumerate() {
        let actual = issues.iter().any(|item| item.index == i);
        false_positive += usize::from(!expected && actual);
        missed += usize::from(*expected && !actual);
    }
    println!(
        "review lines={} flagged={} false_positive={false_positive} missed={missed}",
        samples.len(),
        issues.len()
    );
    assert_eq!((false_positive, missed), (0, 0));
    let mut profile = Profile::default();
    for (language, source, target, term) in [
        ("EN-ES", "Can we go?", "¿Podemos ir?", false),
        ("EN-ES", "Wait!", "¡Espera!", false),
        (
            "EN-ES",
            r"Good night.\NSee you.",
            r"Buenas noches.\NNos vemos.",
            false,
        ),
        ("EN-ES", "The Key", "La Llave", true),
        ("EN-FR", "Wait!", "Attends !", false),
    ] {
        assert!(profile.approve(Pair {
            languages: language.into(),
            source: source.into(),
            target: target.into(),
            term
        }));
    }
    let episode = [
        ("Can we go?", Some("¿Podemos ir?")),
        (r"{\i1}Wait!{\i0}", Some(r"{\i1}¡Espera!{\i0}")),
        ("What is that?", None),
        (
            r"{\an8}Good night.\NSee you.",
            Some(r"{\an8}Buenas noches.\NNos vemos."),
        ),
        ("The Key", None),
        (r"Can {\i1}we{\i0} go?", None),
        (
            r"{\t(0,500,\1c&HFFFFFF&)}Wait!",
            Some(r"{\t(0,500,\1c&HFFFFFF&)}¡Espera!"),
        ),
        ("Wait?", None),
    ];
    let lines: Vec<_> = episode
        .iter()
        .enumerate()
        .map(|(n, (s, _))| SubtitleLine {
            id: n as u64 + 1,
            text: (*s).into(),
            ..Default::default()
        })
        .collect();
    let approved = suggestions(&lines, &profile, "EN-ES");
    for (idx, (_, expected)) in episode.iter().enumerate() {
        let result = approved
            .iter()
            .find(|r| r.index == idx)
            .and_then(|r| r.proposal.as_deref());
        assert_eq!(result, *expected);
    }
    println!(
        "translation memory lines={} correct={} manual={} unexpected=0",
        lines.len(),
        approved.len(),
        lines.len() - approved.len()
    );
}
