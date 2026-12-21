//! Repeatable edit-history benchmark, independent of the window, renderer and decoder.
//! cargo run --release -p snapcue-editor --example typing_cost
use snapcue_contracts::{Document, SubtitleLine};
use snapcue_editor::EditorSession;
use std::time::Instant;

fn main() {
    let mut document = Document::default();
    document.lines = (1..=10_000)
        .map(|id| SubtitleLine {
            id,
            text: format!("Line number {id} for the typing benchmark."),
            ..Default::default()
        })
        .collect();
    let mut editor = EditorSession::new(document);
    editor.mark_saved();
    let start = Instant::now();
    for id in 9_981..=10_000 {
        for key in 1..=10 {
            editor.update_text_typing(id, "á".repeat(key)).unwrap();
        }
        editor.end_typing();
    }
    let typing = start.elapsed();
    assert_eq!(editor.undo_len(), 20);
    let start = Instant::now();
    for _ in 0..20 {
        assert!(editor.undo());
    }
    assert!(!editor.is_modified());
    for _ in 0..20 {
        assert!(editor.redo());
    }
    assert_eq!(editor.document().lines[9_999].text, "á".repeat(10));
    println!("200 keystrokes: {typing:?}, 20 undos + 20 redos: {:?}", start.elapsed());
}
